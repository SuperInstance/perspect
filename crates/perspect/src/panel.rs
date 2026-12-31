//! Panels, frames and cell layouts — the geometry half of a perspective.
//!
//! E5 rendered onto one fixed panel: the 8 x 13 monochrome matrix of
//! `matrix-sim`, 4 x 6 cells of 2 x 2 pixels, with the 13th row left blank.
//! `perspect` turns that geometry into *data* so the battery can ask the
//! question E5 left open in its caveats: what does a bigger cell buy?

/// A monochrome display: `width` x `height` pixels.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Panel {
    /// Pixels across.
    pub width: usize,
    /// Pixels down.
    pub height: usize,
}

impl Panel {
    /// The E5 panel: the 8 x 13 matrix.
    pub const E5: Panel = Panel {
        width: 8,
        height: 13,
    };

    /// Total pixel count — the raw bit budget per frame.
    pub fn pixels(&self) -> usize {
        self.width * self.height
    }
}

/// One monochrome frame: a row-bitmap image, `width <= 64`.
///
/// The pixel at `(x, y)` is bit `x` of row `y`. Rows are `u64` words, which
/// caps panels at 64 pixels wide — comfortably past any panel this battery
/// has been asked about (the widest here is 12).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Frame {
    width: usize,
    height: usize,
    rows: Vec<u64>,
}

impl Frame {
    /// A dark frame for a panel.
    pub fn dark(panel: Panel) -> Frame {
        Frame {
            width: panel.width,
            height: panel.height,
            rows: vec![0u64; panel.height],
        }
    }

    /// Frame dimensions as the panel they fill.
    pub fn panel(&self) -> Panel {
        Panel {
            width: self.width,
            height: self.height,
        }
    }

    /// Read one pixel.
    pub fn get(&self, x: usize, y: usize) -> bool {
        if x >= self.width || y >= self.height {
            return false;
        }
        self.rows[y] & (1u64 << x) != 0
    }

    /// Write one pixel.
    pub fn set(&mut self, x: usize, y: usize, on: bool) {
        if x >= self.width || y >= self.height {
            return;
        }
        if on {
            self.rows[y] |= 1u64 << x;
        } else {
            self.rows[y] &= !(1u64 << x);
        }
    }

    /// Number of lit pixels.
    pub fn count_on(&self) -> u32 {
        self.rows.iter().map(|r| r.count_ones()).sum()
    }

    /// The rows as raw words (used by the pipeline digest).
    pub fn rows(&self) -> &[u64] {
        &self.rows
    }
}

/// Where the cells sit: a `cols` x `rows` grid of `cell_w` x `cell_h` pixels.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CellGrid {
    /// Cell columns.
    pub cols: usize,
    /// Cell rows.
    pub rows: usize,
    /// Pixels across a cell.
    pub cell_w: usize,
    /// Pixels down a cell.
    pub cell_h: usize,
}

/// A grid bound to the panel it renders onto.
///
/// The panel can be larger than the cells' footprint — the E5 layout is
/// 4 x 6 cells of 2 x 2 pixels on an 8 x 13 panel, whose 13th row stays
/// blank; the battery counts coverage over the whole panel, blank row
/// included, exactly as E5 did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Layout {
    /// The cell grid.
    pub grid: CellGrid,
    /// The panel the cells render onto.
    pub panel: Panel,
}

impl CellGrid {
    /// The E5 grid: 4 x 6 cells of 2 x 2 pixels.
    pub const E5: CellGrid = CellGrid {
        cols: 4,
        rows: 6,
        cell_w: 2,
        cell_h: 2,
    };

    /// Number of cells.
    pub fn cells(&self) -> usize {
        self.cols * self.rows
    }

    /// The index of the cell at `(col, row)`.
    pub fn index(&self, col: usize, row: usize) -> usize {
        row * self.cols + col
    }

    /// The `(col, row)` of a cell index.
    pub fn coords(&self, cell: usize) -> (usize, usize) {
        (cell % self.cols, cell / self.cols)
    }

    /// The top-left pixel of a cell.
    pub fn origin(&self, col: usize, row: usize) -> (usize, usize) {
        (col * self.cell_w, row * self.cell_h)
    }
}

impl Layout {
    /// The E5 layout: 4 x 6 cells of 2 x 2 pixels on the 8 x 13 panel.
    pub fn e5() -> Layout {
        Layout {
            grid: CellGrid::E5,
            panel: Panel::E5,
        }
    }

    /// A layout whose panel is exactly the cells' footprint.
    pub fn tight(grid: CellGrid) -> Layout {
        Layout {
            panel: Panel {
                width: grid.cols * grid.cell_w,
                height: grid.rows * grid.cell_h,
            },
            grid,
        }
    }

    /// The E5 grid at 3 x 3 pixels per cell — the first step up in geometry.
    ///
    /// 12 x 18 panel, 216 pixels per frame against the E5 panel's 104.
    pub fn hatch3x3() -> Layout {
        Layout::tight(CellGrid {
            cols: 4,
            rows: 6,
            cell_w: 3,
            cell_h: 3,
        })
    }

    /// The 3 x 5 fallback glyph layout E5 stashed but could never host.
    ///
    /// 12 x 30 panel, 360 pixels per frame: the price of distance-5 arrows.
    pub fn glyph3x5() -> Layout {
        Layout::tight(CellGrid {
            cols: 4,
            rows: 6,
            cell_w: 3,
            cell_h: 5,
        })
    }
}

/// Light every pixel of one cell.
pub fn fill_cell(frame: &mut Frame, grid: &CellGrid, col: usize, row: usize) {
    let (x0, y0) = grid.origin(col, row);
    for dy in 0..grid.cell_h {
        for dx in 0..grid.cell_w {
            frame.set(x0 + dx, y0 + dy, true);
        }
    }
}

/// Write a bit pattern into one cell.
///
/// Bit `b` of `pattern` is the pixel at `(b % cell_w, b / cell_w)` inside
/// the cell — for 2 x 2 that is bit 0 = top-left, bit 1 = top-right,
/// bit 2 = bottom-left, bit 3 = bottom-right, matching `matrix-sim`'s
/// `Spatial2x2` order E5 used.
pub fn set_cell_pattern(frame: &mut Frame, grid: &CellGrid, col: usize, row: usize, pattern: u32) {
    let (x0, y0) = grid.origin(col, row);
    for b in 0..(grid.cell_w * grid.cell_h) {
        frame.set(
            x0 + (b % grid.cell_w),
            y0 + (b / grid.cell_w),
            pattern & (1u32 << b) != 0,
        );
    }
}

/// Read one cell back as a bit pattern (the inverse of `set_cell_pattern`).
pub fn cell_bits(frame: &Frame, grid: &CellGrid, col: usize, row: usize) -> u32 {
    let (x0, y0) = grid.origin(col, row);
    let mut bits = 0u32;
    for b in 0..(grid.cell_w * grid.cell_h) {
        if frame.get(x0 + (b % grid.cell_w), y0 + (b / grid.cell_w)) {
            bits |= 1u32 << b;
        }
    }
    bits
}

/// Is the cell lit by a majority of its pixels (ties count as lit)?
///
/// E5's rule for 2 x 2 cells was `count_ones() >= 2`; `2 * ones >= pixels`
/// is the same rule at any cell size.
pub fn cell_majority(frame: &Frame, grid: &CellGrid, col: usize, row: usize) -> bool {
    2 * cell_bits(frame, grid, col, row).count_ones() as usize >= grid.cell_w * grid.cell_h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_round_trips_pixels() {
        let mut f = Frame::dark(Panel::E5);
        f.set(0, 0, true);
        f.set(7, 12, true);
        assert!(f.get(0, 0) && f.get(7, 12));
        assert!(!f.get(1, 0));
        assert_eq!(f.count_on(), 2);
        f.set(0, 0, false);
        assert!(!f.get(0, 0));
        assert_eq!(f.count_on(), 1);
    }

    #[test]
    fn frame_ignores_out_of_bounds_writes() {
        let mut f = Frame::dark(Panel::E5);
        f.set(8, 0, true);
        f.set(0, 13, true);
        assert_eq!(f.count_on(), 0);
        assert!(!f.get(8, 0) && !f.get(0, 13));
    }

    #[test]
    fn e5_layout_fits_its_panel() {
        let l = Layout::e5();
        assert_eq!(l.grid.cells(), 24);
        assert!(l.grid.cols * l.grid.cell_w <= l.panel.width);
        assert!(
            l.grid.rows * l.grid.cell_h + 1 == l.panel.height,
            "the 13th row is blank"
        );
        assert_eq!(l.panel.pixels(), 104);
    }

    #[test]
    fn bigger_layouts_host_their_cells_exactly() {
        assert_eq!(Layout::hatch3x3().panel.pixels(), 216);
        assert_eq!(Layout::glyph3x5().panel.pixels(), 360);
        for l in [Layout::hatch3x3(), Layout::glyph3x5()] {
            assert_eq!(l.grid.cols * l.grid.cell_w, l.panel.width);
            assert_eq!(l.grid.rows * l.grid.cell_h, l.panel.height);
        }
    }

    #[test]
    fn cell_pattern_round_trips_at_every_geometry() {
        for l in [Layout::e5(), Layout::hatch3x3(), Layout::glyph3x5()] {
            let bits = l.grid.cell_w * l.grid.cell_h;
            for pattern in [0u32, 1, (1 << bits) - 1, 0b0100_1101] {
                let mut f = Frame::dark(l.panel);
                set_cell_pattern(&mut f, &l.grid, 2, 3, pattern);
                assert_eq!(cell_bits(&f, &l.grid, 2, 3), pattern & ((1 << bits) - 1));
            }
        }
    }

    #[test]
    fn bit_order_is_row_major_inside_the_cell() {
        // bit 0 = top-left, bit 1 = top-right, bit 2 = bottom-left.
        let grid = CellGrid::E5;
        let mut f = Frame::dark(Panel::E5);
        set_cell_pattern(&mut f, &grid, 0, 0, 0b0011);
        assert!(f.get(0, 0) && f.get(1, 0) && !f.get(0, 1) && !f.get(1, 1));
        set_cell_pattern(&mut f, &grid, 0, 0, 0b0100);
        assert!(f.get(0, 1) && !f.get(1, 0) && !f.get(1, 1));
    }

    #[test]
    fn majority_counts_ties_as_lit() {
        let grid = CellGrid::E5;
        let mut f = Frame::dark(Panel::E5);
        set_cell_pattern(&mut f, &grid, 0, 0, 0b0011);
        assert!(cell_majority(&f, &grid, 0, 0));
        set_cell_pattern(&mut f, &grid, 0, 0, 0b0001);
        assert!(!cell_majority(&f, &grid, 0, 0));
        // On a 3x3 cell a majority is 5 of 9; 4 lit does not reach it.
        let l3 = Layout::hatch3x3();
        let mut f3 = Frame::dark(l3.panel);
        set_cell_pattern(&mut f3, &l3.grid, 0, 0, 0b0000_0111);
        assert!(!cell_majority(&f3, &l3.grid, 0, 0));
        set_cell_pattern(&mut f3, &l3.grid, 0, 0, 0b0001_1111);
        assert!(cell_majority(&f3, &l3.grid, 0, 0));
    }
}
