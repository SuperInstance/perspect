//! Direction alphabets: the eight compass classes and their bit patterns.
//!
//! Ported from `spasim-matrix` (E5), which itself followed `matrix-sim`'s
//! sub-cell bit order, plus two alphabets E5 only pointed at: the stashed
//! 3 x 5 fallback glyph set, and a designed 3 x 3 lattice-line code.
//!
//! The alphabets are the whole story of the geometry law: eight direction
//! classes in four bits top out at Hamming distance 2; nine and fifteen
//! bits buy distance 4 and beyond. Distance is noise tolerance, and noise
//! tolerance is legibility — see `RESULTS-E6.md` in the repository root.

/// Number of direction classes (eight compass points).
pub const DIR_COUNT: usize = 8;

/// Class labels, counter-clockwise from east.
pub const DIR_LABELS: [&str; DIR_COUNT] = ["E", "NE", "N", "NW", "W", "SW", "S", "SE"];

/// One-character arrows for each class, for terminal previews.
pub const DIR_ARROWS: [char; DIR_COUNT] = ['→', '↗', '↑', '↖', '←', '↙', '↓', '↘'];

/// The 2 x 2 sub-cell hatch patterns, one per direction class.
///
/// Bit order matches `matrix-sim`'s `Spatial2x2`: bit 0 = top-left,
/// bit 1 = top-right, bit 2 = bottom-left, bit 3 = bottom-right.
///
/// The eight words are the odd-parity code of length four, so the minimum
/// pairwise Hamming distance is 2 — the best eight words in four bits can do.
/// `[real]` — E5's alphabet, unchanged.
pub const HATCH: [u8; DIR_COUNT] = [
    0b0001, 0b0010, 0b0100, 0b0111, 0b1000, 0b1011, 0b1101, 0b1110,
];

/// The 3 x 5 fallback glyph set (one 15-bit word per direction class).
///
/// E5 kept this alphabet but could never host it: an 8 x 13 panel cannot fit
/// three-wide cells. `perspect` runs it on the 12 x 30 layout.
/// Bit `b` is the pixel at `(b % 3, b / 3)` inside a 3-wide, 5-tall cell,
/// which is the order that makes the words draw as compass arrows.
/// `[real]` — E5's alphabet, unchanged (E5 asserted minimum distance >= 4).
pub const GLYPH_3X5: [u16; DIR_COUNT] = [2272, 5412, 1194, 17481, 904, 4692, 10896, 18705];

/// The 3 x 3 lattice-line patterns, one per direction class.
///
/// `[design]` — new in `perspect`. Eight lines of the affine plane AG(2, 3):
/// each glyph is a three-point line of the 3 x 3 lattice, so any two glyphs
/// share at most one point and the minimum pairwise Hamming distance is 4 —
/// twice `HATCH`'s, for a cell of 9 pixels instead of 4. Six of the eight
/// read as clean compass strokes (the middle row is E, the middle column N,
/// the two main diagonals NE and NW, the bottom row W, the left column S);
/// SE and SW land on the wrap-around lines of the lattice and read as
/// staircases — the price of a distance-4 code in 9 pixels.
///
/// Bit `b` is the pixel at `(b % 3, b / 3)` inside the cell.
pub const HATCH3: [u16; DIR_COUNT] = [56, 84, 146, 273, 448, 161, 73, 98];

/// The compass class containing `angle` (radians, counter-clockwise from east).
pub fn dir_index(angle: f64) -> usize {
    let deg = angle.to_degrees().rem_euclid(360.0);
    (((deg + 22.5) / 45.0).floor() as usize) % DIR_COUNT
}

/// The centre angle (radians) of a compass class.
pub fn dir_angle(index: usize) -> f64 {
    (index % DIR_COUNT) as f64 * (core::f64::consts::PI / 4.0)
}

/// The label of a compass class.
pub fn dir_label(index: usize) -> &'static str {
    DIR_LABELS[index % DIR_COUNT]
}

/// The arrow character of a compass class.
pub fn dir_arrow(index: usize) -> char {
    DIR_ARROWS[index % DIR_COUNT]
}

/// Hamming distance between two bit patterns.
pub fn hamming(a: u32, b: u32) -> u32 {
    (a ^ b).count_ones()
}

/// The minimum pairwise Hamming distance of an alphabet.
pub fn min_distance(alphabet: &[u32]) -> u32 {
    let mut best = u32::MAX;
    for (i, &a) in alphabet.iter().enumerate() {
        for &b in alphabet.iter().skip(i + 1) {
            best = best.min(hamming(a, b));
        }
    }
    if best == u32::MAX {
        0
    } else {
        best
    }
}

/// The nearest hatch pattern to `pattern`; ties go to the lowest class index.
pub fn classify_hatch(pattern: u8) -> usize {
    nearest(
        HATCH
            .iter()
            .map(|&c| c as u32)
            .collect::<Vec<u32>>()
            .as_slice(),
        pattern as u32,
    )
}

/// The nearest 3 x 3 lattice pattern; ties go to the lowest class index.
pub fn classify_hatch3(bits: u16) -> usize {
    nearest(
        HATCH3
            .iter()
            .map(|&c| c as u32)
            .collect::<Vec<u32>>()
            .as_slice(),
        (bits & 0x01ff) as u32,
    )
}

/// The nearest 3 x 5 glyph to `bits`; ties go to the lowest class index.
pub fn classify_glyph(bits: u16) -> usize {
    nearest(
        GLYPH_3X5
            .iter()
            .map(|&c| c as u32)
            .collect::<Vec<u32>>()
            .as_slice(),
        (bits & 0x7fff) as u32,
    )
}

/// The nearest alphabet entry to `pattern`; ties go to the lowest index.
fn nearest(alphabet: &[u32], pattern: u32) -> usize {
    let mut best = 0;
    let mut best_d = u32::MAX;
    for (i, &code) in alphabet.iter().enumerate() {
        let d = hamming(pattern, code);
        if d < best_d {
            best_d = d;
            best = i;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direction_indices_round_trip() {
        for i in 0..DIR_COUNT {
            let a = dir_angle(i);
            assert_eq!(dir_index(a), i, "{}", dir_label(i));
            assert_eq!(dir_index(a + 0.2), i);
            assert_eq!(dir_index(a - 0.2), i);
        }
        assert_eq!(dir_index(0.0), 0);
        assert_eq!(dir_index(core::f64::consts::FRAC_PI_2), 2);
        assert_eq!(dir_index(-core::f64::consts::FRAC_PI_2), 6);
        assert_eq!(dir_index(7.0 * core::f64::consts::PI / 4.0), 7);
    }

    #[test]
    fn hatch_is_the_odd_parity_code_with_distance_two() {
        for (i, &code) in HATCH.iter().enumerate() {
            assert_eq!(code.count_ones() % 2, 1, "{}", dir_label(i));
        }
        let words: Vec<u32> = HATCH.iter().map(|&c| c as u32).collect();
        assert_eq!(min_distance(&words), 2);
    }

    #[test]
    fn hatch_patterns_decode_to_their_own_class() {
        for (i, &code) in HATCH.iter().enumerate() {
            assert_eq!(classify_hatch(code), i);
        }
    }

    #[test]
    fn glyph_3x5_is_decodable() {
        // E5 asserted >= 4; the actual minimum is measured here.
        let words: Vec<u32> = GLYPH_3X5.iter().map(|&c| c as u32).collect();
        assert!(
            min_distance(&words) >= 4,
            "minimum distance {}",
            min_distance(&words)
        );
        for (i, &code) in GLYPH_3X5.iter().enumerate() {
            assert_eq!(classify_glyph(code), i, "{}", dir_label(i));
        }
    }

    #[test]
    fn hatch3_reaches_distance_four() {
        let words: Vec<u32> = HATCH3.iter().map(|&c| c as u32).collect();
        assert_eq!(
            min_distance(&words),
            4,
            "AG(2,3) lines share at most one point"
        );
        for (i, &code) in HATCH3.iter().enumerate() {
            assert_eq!(classify_hatch3(code), i, "{}", dir_label(i));
            assert_eq!(code.count_ones(), 3, "every glyph is a three-point line");
        }
    }

    #[test]
    fn glyph_3x5_bits_draw_compass_arrows() {
        // Bit b is (b % 3, b / 3): class 0 (E) must be a right arrow —
        // a shaft with a chevron head — and class 2 (N) an up stroke.
        let lit = |word: u16| {
            (0..15)
                .filter(|b| word & (1 << b) != 0)
                .map(|b| (b % 3, b / 3))
                .collect::<Vec<(usize, usize)>>()
        };
        let east = lit(GLYPH_3X5[0]);
        assert!(
            east.contains(&(0, 2)) && east.contains(&(1, 2)),
            "E has a shaft"
        );
        assert!(
            east.contains(&(2, 1)) && east.contains(&(2, 3)),
            "E has a chevron head"
        );
        let north = lit(GLYPH_3X5[2]);
        assert!(
            north.contains(&(1, 0)),
            "N starts at the top of the centre column"
        );
        assert!(
            north.contains(&(1, 2)) || north.contains(&(1, 3)),
            "N runs down the centre"
        );
        assert!(
            north.contains(&(0, 1)) && north.contains(&(2, 1)),
            "N has a chevron head"
        );
    }
}
