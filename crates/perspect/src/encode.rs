//! The candidate encodings and their noise-free decoders.
//!
//! The E5 trio (`threshold`, `hatched-2x2`, `pulse12`) is ported with its
//! arithmetic unchanged so the battery reproduces E5's published numbers;
//! `hatch3x3` and `glyph3x5` are the geometries E5 pointed at but could
//! not host on the 8 x 13 panel. All five implement one trait, so the
//! battery — and your own encodings, see `docs/ENCODINGS.md` — grade
//! through the same hole.

use crate::field::{Labels, MAG_CLASSES};
use crate::glyph::{
    classify_glyph, classify_hatch, classify_hatch3, DIR_COUNT, GLYPH_3X5, HATCH, HATCH3,
};
use crate::panel::{
    cell_bits, cell_majority, fill_cell, set_cell_pattern, CellGrid, Frame, Layout,
};

/// Frames in the pulse encoding: the period of `PieceCode::Pulse12`.
pub const PULSE_FRAMES: usize = 12;

/// Compass slots in the pulse encoding (four slots of three frames).
pub const PULSE_SLOTS: usize = 4;

/// Frames per pulse slot.
pub const PULSE_SLOT_FRAMES: usize = PULSE_FRAMES / PULSE_SLOTS;

/// Frames lit per magnitude class.
pub const PULSE_DUTY: [usize; MAG_CLASSES] = [3, 6, 9, 12];

/// How a field's quantised labels become frames on a panel.
///
/// An encoding is half of a perspective: the window (the layout) is the
/// other half. Implement this and the battery grades your encoding with the
/// same coverage / contrast / reader / verdict machinery as the built-ins.
pub trait CellEncoding {
    /// The name used in reports.
    fn name(&self) -> &'static str;

    /// Frames the encoding needs per field state.
    fn frames(&self) -> usize;

    /// Bits of cell state the encoding can convey.
    fn bits_per_cell(&self) -> f64;

    /// Direction classes the encoding can express (0 = no direction channel).
    fn dir_classes(&self) -> usize;

    /// Magnitude groups the encoding can express (`None` = no magnitude channel).
    fn mag_groups(&self) -> Option<usize>;

    /// Bits in one per-cell observation, the reader's input.
    fn obs_bits(&self) -> usize;

    /// Render the labelled field onto the layout's panel.
    fn render(&self, labels: &Labels, layout: &Layout) -> Vec<Frame>;

    /// The per-cell bitmap the reader sees.
    fn cell_observation(&self, frames: &[Frame], layout: &Layout, cell: usize) -> u32;

    /// The direction class each cell decodes to, noise-free (`None` if the
    /// encoding cannot say — pulse cells at full duty lose their direction).
    fn decode_dir(&self, frames: &[Frame], layout: &Layout) -> Vec<Option<u8>>;

    /// The direction class an encoding can express for a truth class.
    ///
    /// A four-class encoding answers the compass *slot*, so its answer for
    /// class 5 (SW) is 4 (W) — E5's `quantised_class`.
    fn quantised_class(&self, class: u8) -> u8 {
        if self.dir_classes() >= DIR_COUNT {
            class
        } else {
            (class / 2) * 2
        }
    }

    /// The magnitude group an encoding can express for a truth class.
    fn quantised_mag(&self, mag: u8) -> u8 {
        match self.mag_groups() {
            None => mag,
            Some(2) => mag / 2,
            Some(_) => mag,
        }
    }

    /// The truth quantised to what the encoding can express (E5's `quantised_truth`).
    fn quantised_truth(&self, labels: &Labels) -> Labels {
        let mut out = labels.clone();
        if self.dir_classes() < DIR_COUNT {
            for d in out.dir.iter_mut() {
                *d = (*d / 2) * 2;
            }
        }
        out
    }
}

/// Guard: an alphabet drawn for `w x h` pixels per cell refuses smaller
/// cells, where its patterns would be silently truncated.
fn expect_cells(name: &str, layout: &Layout, w: usize, h: usize) {
    assert!(
        layout.grid.cell_w == w && layout.grid.cell_h == h,
        "{name} needs {w}x{h} cells; layout gives {}x{}",
        layout.grid.cell_w,
        layout.grid.cell_h
    );
}

/// The E5 trio, in report order.
pub fn e5_encodings() -> Vec<Box<dyn CellEncoding>> {
    vec![Box::new(Threshold), Box::new(Hatch2x2), Box::new(Pulse12)]
}

/// Every built-in encoding, in report order.
pub fn all_encodings() -> Vec<Box<dyn CellEncoding>> {
    vec![
        Box::new(Threshold),
        Box::new(Hatch2x2),
        Box::new(Pulse12),
        Box::new(Hatch3x3),
        Box::new(Glyph3x5),
    ]
}

/// `threshold` — binary magnitude: the cell block is lit in the fast half.
///
/// `[real]` — E5's encoding, unchanged. One bit per cell of magnitude and
/// nothing else: the direction battery scores it zero by construction.
#[derive(Clone, Copy, Debug)]
pub struct Threshold;

impl CellEncoding for Threshold {
    fn name(&self) -> &'static str {
        "threshold"
    }
    fn frames(&self) -> usize {
        1
    }
    fn bits_per_cell(&self) -> f64 {
        1.0
    }
    fn dir_classes(&self) -> usize {
        0
    }
    fn mag_groups(&self) -> Option<usize> {
        Some(2)
    }
    fn obs_bits(&self) -> usize {
        1
    }
    fn render(&self, labels: &Labels, layout: &Layout) -> Vec<Frame> {
        let mut frame = Frame::dark(layout.panel);
        for row in 0..layout.grid.rows {
            for col in 0..layout.grid.cols {
                let idx = layout.grid.index(col, row);
                if labels.mag[idx] >= (MAG_CLASSES / 2) as u8 {
                    fill_cell(&mut frame, &layout.grid, col, row);
                }
            }
        }
        vec![frame]
    }
    fn cell_observation(&self, frames: &[Frame], layout: &Layout, cell: usize) -> u32 {
        let (col, row) = layout.grid.coords(cell);
        u32::from(cell_majority(&frames[0], &layout.grid, col, row))
    }
    fn decode_dir(&self, _frames: &[Frame], layout: &Layout) -> Vec<Option<u8>> {
        vec![None; layout.grid.cells()]
    }
}

/// `hatched-2x2` — direction inside the cell as a 2 x 2 sub-pixel pattern.
///
/// `[real]` — E5's encoding, unchanged: the odd-parity code, minimum
/// Hamming distance 2, the best eight words in four bits can do.
#[derive(Clone, Copy, Debug)]
pub struct Hatch2x2;

impl CellEncoding for Hatch2x2 {
    fn name(&self) -> &'static str {
        "hatched-2x2"
    }
    fn frames(&self) -> usize {
        1
    }
    fn bits_per_cell(&self) -> f64 {
        3.0
    }
    fn dir_classes(&self) -> usize {
        8
    }
    fn mag_groups(&self) -> Option<usize> {
        None
    }
    fn obs_bits(&self) -> usize {
        4
    }
    fn render(&self, labels: &Labels, layout: &Layout) -> Vec<Frame> {
        expect_cells(self.name(), layout, 2, 2);
        let mut frame = Frame::dark(layout.panel);
        for row in 0..layout.grid.rows {
            for col in 0..layout.grid.cols {
                let idx = layout.grid.index(col, row);
                set_cell_pattern(
                    &mut frame,
                    &layout.grid,
                    col,
                    row,
                    HATCH[labels.dir[idx] as usize] as u32,
                );
            }
        }
        vec![frame]
    }
    fn cell_observation(&self, frames: &[Frame], layout: &Layout, cell: usize) -> u32 {
        let (col, row) = layout.grid.coords(cell);
        cell_bits(&frames[0], &layout.grid, col, row)
    }
    fn decode_dir(&self, frames: &[Frame], layout: &Layout) -> Vec<Option<u8>> {
        expect_cells(self.name(), layout, 2, 2);
        (0..layout.grid.cells())
            .map(|cell| {
                let (col, row) = layout.grid.coords(cell);
                Some(classify_hatch(cell_bits(&frames[0], &layout.grid, col, row) as u8) as u8)
            })
            .collect()
    }
}

/// `pulse12` — a twelve-frame duty cycle: the slot carries direction, the
/// duty length carries magnitude.
///
/// `[real]` — E5's encoding, unchanged. The timing is `matrix-sim`'s
/// `PieceCode::Pulse12`. The fastest cells light every slot and lose their
/// direction entirely — the encoding trades it away for a graded magnitude.
#[derive(Clone, Copy, Debug)]
pub struct Pulse12;

impl CellEncoding for Pulse12 {
    fn name(&self) -> &'static str {
        "pulse12"
    }
    fn frames(&self) -> usize {
        PULSE_FRAMES
    }
    fn bits_per_cell(&self) -> f64 {
        4.0
    }
    fn dir_classes(&self) -> usize {
        4
    }
    fn mag_groups(&self) -> Option<usize> {
        Some(MAG_CLASSES)
    }
    fn obs_bits(&self) -> usize {
        PULSE_FRAMES
    }
    fn render(&self, labels: &Labels, layout: &Layout) -> Vec<Frame> {
        let mut frames = vec![Frame::dark(layout.panel); PULSE_FRAMES];
        for row in 0..layout.grid.rows {
            for col in 0..layout.grid.cols {
                let idx = layout.grid.index(col, row);
                let slot = (labels.dir[idx] as usize) / 2;
                let duty = PULSE_DUTY[labels.mag[idx] as usize];
                let start = slot * PULSE_SLOT_FRAMES;
                for (f, frame) in frames.iter_mut().enumerate() {
                    let rel = (f + PULSE_FRAMES - start) % PULSE_FRAMES;
                    if rel < duty {
                        fill_cell(frame, &layout.grid, col, row);
                    }
                }
            }
        }
        frames
    }
    fn cell_observation(&self, frames: &[Frame], layout: &Layout, cell: usize) -> u32 {
        let (col, row) = layout.grid.coords(cell);
        let mut bits = 0u32;
        for (f, frame) in frames.iter().enumerate().take(PULSE_FRAMES) {
            if cell_majority(frame, &layout.grid, col, row) {
                bits |= 1 << f;
            }
        }
        bits
    }
    fn decode_dir(&self, frames: &[Frame], layout: &Layout) -> Vec<Option<u8>> {
        let mut out = Vec::with_capacity(layout.grid.cells());
        for cell in 0..layout.grid.cells() {
            let (col, row) = layout.grid.coords(cell);
            let (slots, _lit) = pulse_signature(frames, &layout.grid, col, row);
            out.push(pulse_start_slot(slots).map(|slot| (slot * 2) as u8));
        }
        out
    }
}

/// `hatch3x3` — the 3 x 3 lattice-line code, minimum Hamming distance 4.
///
/// `[design]` — new in `perspect`: eight lines of AG(2, 3) on a 12 x 18
/// panel. Twice the noise tolerance of `hatched-2x2` for twice the pixels.
#[derive(Clone, Copy, Debug)]
pub struct Hatch3x3;

impl CellEncoding for Hatch3x3 {
    fn name(&self) -> &'static str {
        "hatch3x3"
    }
    fn frames(&self) -> usize {
        1
    }
    fn bits_per_cell(&self) -> f64 {
        3.0
    }
    fn dir_classes(&self) -> usize {
        8
    }
    fn mag_groups(&self) -> Option<usize> {
        None
    }
    fn obs_bits(&self) -> usize {
        9
    }
    fn render(&self, labels: &Labels, layout: &Layout) -> Vec<Frame> {
        expect_cells(self.name(), layout, 3, 3);
        let mut frame = Frame::dark(layout.panel);
        for row in 0..layout.grid.rows {
            for col in 0..layout.grid.cols {
                let idx = layout.grid.index(col, row);
                set_cell_pattern(
                    &mut frame,
                    &layout.grid,
                    col,
                    row,
                    HATCH3[labels.dir[idx] as usize] as u32,
                );
            }
        }
        vec![frame]
    }
    fn cell_observation(&self, frames: &[Frame], layout: &Layout, cell: usize) -> u32 {
        let (col, row) = layout.grid.coords(cell);
        cell_bits(&frames[0], &layout.grid, col, row)
    }
    fn decode_dir(&self, frames: &[Frame], layout: &Layout) -> Vec<Option<u8>> {
        expect_cells(self.name(), layout, 3, 3);
        (0..layout.grid.cells())
            .map(|cell| {
                let (col, row) = layout.grid.coords(cell);
                Some(classify_hatch3(cell_bits(&frames[0], &layout.grid, col, row) as u16) as u8)
            })
            .collect()
    }
}

/// `glyph3x5` — E5's stashed 3 x 5 fallback alphabet, finally hosted.
///
/// `[real]` alphabet (E5 stored it; no 8 x 13 panel could fit it) on a
/// `[design]` layout: 3-wide, 5-tall cells on a 12 x 30 panel.
#[derive(Clone, Copy, Debug)]
pub struct Glyph3x5;

impl CellEncoding for Glyph3x5 {
    fn name(&self) -> &'static str {
        "glyph3x5"
    }
    fn frames(&self) -> usize {
        1
    }
    fn bits_per_cell(&self) -> f64 {
        3.0
    }
    fn dir_classes(&self) -> usize {
        8
    }
    fn mag_groups(&self) -> Option<usize> {
        None
    }
    fn obs_bits(&self) -> usize {
        15
    }
    fn render(&self, labels: &Labels, layout: &Layout) -> Vec<Frame> {
        expect_cells(self.name(), layout, 3, 5);
        let mut frame = Frame::dark(layout.panel);
        for row in 0..layout.grid.rows {
            for col in 0..layout.grid.cols {
                let idx = layout.grid.index(col, row);
                set_cell_pattern(
                    &mut frame,
                    &layout.grid,
                    col,
                    row,
                    GLYPH_3X5[labels.dir[idx] as usize] as u32,
                );
            }
        }
        vec![frame]
    }
    fn cell_observation(&self, frames: &[Frame], layout: &Layout, cell: usize) -> u32 {
        let (col, row) = layout.grid.coords(cell);
        cell_bits(&frames[0], &layout.grid, col, row)
    }
    fn decode_dir(&self, frames: &[Frame], layout: &Layout) -> Vec<Option<u8>> {
        expect_cells(self.name(), layout, 3, 5);
        (0..layout.grid.cells())
            .map(|cell| {
                let (col, row) = layout.grid.coords(cell);
                Some(classify_glyph(cell_bits(&frames[0], &layout.grid, col, row) as u16) as u8)
            })
            .collect()
    }
}

/// The pulse signature of one cell: the lit slots and the lit frame count.
pub fn pulse_signature(frames: &[Frame], grid: &CellGrid, col: usize, row: usize) -> (u32, usize) {
    let mut slots = 0u32;
    let mut lit = 0usize;
    for (f, frame) in frames.iter().enumerate().take(PULSE_FRAMES) {
        if cell_majority(frame, grid, col, row) {
            lit += 1;
            slots |= 1 << (f / PULSE_SLOT_FRAMES);
        }
    }
    (slots, lit)
}

/// The slot a lit run starts in, if it is unambiguous.
pub fn pulse_start_slot(slots: u32) -> Option<usize> {
    let full = (1u32 << PULSE_SLOTS) - 1;
    if slots == 0 || slots == full {
        return None;
    }
    for s in 0..PULSE_SLOTS {
        let here = slots & (1 << s) != 0;
        let before = slots & (1 << ((s + PULSE_SLOTS - 1) % PULSE_SLOTS)) != 0;
        if here && !before {
            return Some(s);
        }
    }
    None
}

/// The magnitude class a lit-frame count belongs to.
pub fn magnitude_class(lit: usize) -> u8 {
    let mut c = 0u8;
    for t in PULSE_DUTY {
        if lit >= t {
            c += 1;
        }
    }
    c.saturating_sub(1)
}

/// Decode the pulse encoding (noise free): the run start is the direction
/// slot, the run length the magnitude class.
pub fn decode_pulse(frames: &[Frame], layout: &Layout) -> (Vec<Option<u8>>, Vec<u8>) {
    let mut dirs = Vec::with_capacity(layout.grid.cells());
    let mut mags = Vec::with_capacity(layout.grid.cells());
    for cell in 0..layout.grid.cells() {
        let (col, row) = layout.grid.coords(cell);
        let (slots, lit) = pulse_signature(frames, &layout.grid, col, row);
        mags.push(magnitude_class(lit));
        dirs.push(pulse_start_slot(slots).map(|slot| (slot * 2) as u8));
    }
    (dirs, mags)
}

/// Decode the threshold encoding (noise free): lit cells are the fast half.
pub fn decode_threshold_mag(frames: &[Frame], layout: &Layout) -> Vec<u8> {
    (0..layout.grid.cells())
        .map(|cell| {
            let (col, row) = layout.grid.coords(cell);
            if cell_majority(&frames[0], &layout.grid, col, row) {
                (MAG_CLASSES - 1) as u8
            } else {
                0
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn labelled_grid(labels: &Labels, layout: &Layout) -> bool {
        labels.dir.len() == layout.grid.cells()
    }

    #[test]
    fn pulse_slots_and_duty_cover_the_period() {
        assert_eq!(PULSE_SLOT_FRAMES * PULSE_SLOTS, PULSE_FRAMES);
        for duty in PULSE_DUTY {
            assert!(duty <= PULSE_FRAMES);
            assert_eq!(duty % PULSE_SLOT_FRAMES, 0);
        }
    }

    #[test]
    fn hatched_render_round_trips() {
        let layout = Layout::e5();
        let mut rng = Rng::new(3);
        let mut labels = Labels::random(&mut rng, &layout.grid);
        for (i, slot) in labels.dir.iter_mut().enumerate() {
            *slot = (i % 8) as u8;
        }
        assert!(labelled_grid(&labels, &layout));
        let r = Hatch2x2.render(&labels, &layout);
        let d = Hatch2x2.decode_dir(&r, &layout);
        assert_eq!(d, labels.dir.iter().map(|&d| Some(d)).collect::<Vec<_>>());
    }

    #[test]
    fn pulse_render_round_trips_direction_and_magnitude() {
        let layout = Layout::e5();
        let mut labels = Labels::new(&layout.grid);
        for i in 0..layout.grid.cells() {
            labels.dir[i] = ((i % 4) * 2) as u8;
            labels.mag[i] = (i % 3) as u8;
        }
        let r = Pulse12.render(&labels, &layout);
        let (dirs, mags) = decode_pulse(&r, &layout);
        assert_eq!(
            dirs,
            labels.dir.iter().map(|&d| Some(d)).collect::<Vec<_>>()
        );
        assert_eq!(mags, labels.mag);
    }

    #[test]
    fn the_top_magnitude_class_saturates_the_pulse() {
        // Duty 12 lights every slot, so the direction of the fastest cells is
        // not recoverable: the encoding trades it away.
        let layout = Layout::e5();
        let mut labels = Labels::new(&layout.grid);
        labels.mag[0] = 3;
        labels.dir[0] = 2;
        let r = Pulse12.render(&labels, &layout);
        let (slots, lit) = pulse_signature(&r, &layout.grid, 0, 0);
        assert_eq!(lit, PULSE_FRAMES);
        assert_eq!(pulse_start_slot(slots), None);
    }

    #[test]
    fn threshold_lights_exactly_the_fast_half() {
        let layout = Layout::e5();
        let mut labels = Labels::new(&layout.grid);
        for (i, m) in labels.mag.iter_mut().enumerate() {
            *m = (i % MAG_CLASSES) as u8;
        }
        let r = Threshold.render(&labels, &layout);
        for (cell, &mag) in labels.mag.iter().enumerate() {
            let (col, row) = layout.grid.coords(cell);
            let (x0, y0) = layout.grid.origin(col, row);
            let lit = (0..layout.grid.cell_h)
                .all(|dy| (0..layout.grid.cell_w).all(|dx| r[0].get(x0 + dx, y0 + dy)));
            assert_eq!(lit, mag >= 2, "cell {cell}");
        }
    }

    #[test]
    fn every_encoding_round_trips_direction_noise_free() {
        // Each alphabet renders on the layout it was drawn for.
        let cases: Vec<(Layout, Box<dyn CellEncoding>)> = vec![
            (Layout::e5(), Box::new(Threshold)),
            (Layout::e5(), Box::new(Hatch2x2)),
            (Layout::e5(), Box::new(Pulse12)),
            (Layout::hatch3x3(), Box::new(Hatch3x3)),
            (Layout::glyph3x5(), Box::new(Glyph3x5)),
        ];
        for (layout, enc) in cases {
            if enc.dir_classes() == 0 {
                continue;
            }
            let mut labels = Labels::new(&layout.grid);
            for (i, d) in labels.dir.iter_mut().enumerate() {
                *d = ((i % enc.dir_classes()) * if enc.dir_classes() == 8 { 1 } else { 2 }) as u8;
            }
            let frames = enc.render(&labels, &layout);
            let decoded = enc.decode_dir(&frames, &layout);
            for (i, d) in decoded.iter().enumerate() {
                let expect = enc.quantised_class(labels.dir[i]);
                assert_eq!(*d, Some(expect), "{} cell {i}", enc.name());
            }
        }
    }

    #[test]
    fn bigger_cells_round_trip_too() {
        let cases: Vec<(&str, Layout, Box<dyn CellEncoding>)> = vec![
            ("hatch3x3", Layout::hatch3x3(), Box::new(Hatch3x3)),
            ("glyph3x5", Layout::glyph3x5(), Box::new(Glyph3x5)),
        ];
        for (name, layout, enc) in cases {
            let mut labels = Labels::new(&layout.grid);
            for (i, d) in labels.dir.iter_mut().enumerate() {
                *d = (i % 8) as u8;
            }
            let frames = enc.render(&labels, &layout);
            let decoded = enc.decode_dir(&frames, &layout);
            assert_eq!(
                decoded,
                labels.dir.iter().map(|&d| Some(d)).collect::<Vec<_>>(),
                "{name} on {}x{}",
                layout.panel.width,
                layout.panel.height
            );
        }
    }
}
