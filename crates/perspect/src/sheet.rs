//! Rendering surfaces: the PPM contact sheet and terminal previews.
//!
//! The contact sheet is the artefact a human needs in order to judge a
//! panel; the metrics only say what a machine reader can recover. The
//! ASCII previews are `perspect`'s addition: the same panels and the same
//! fields, inspectable in a terminal or a README, so the open human
//! judgement E5 shipped with becomes cheap to attempt (it is still
//! `[unverified]` until someone actually makes it).

use std::path::Path;

use crate::glyph::{dir_arrow, DIR_COUNT};
use crate::panel::{CellGrid, Frame};

/// How many sheet pixels one panel pixel is worth.
pub const SCALE: usize = 6;

/// Gap between panels, in sheet pixels.
pub const GAP: usize = 6;

/// Sheet margin, in sheet pixels.
pub const MARGIN: usize = 6;

/// Panels per row on the sheet.
pub const SHEET_COLS: usize = 4;

/// An RGB image.
#[derive(Clone, Debug)]
pub struct Sheet {
    /// Width in pixels.
    pub width: usize,
    /// Height in pixels.
    pub height: usize,
    /// The RGB bytes, three per pixel.
    pub rgb: Vec<u8>,
}

impl Sheet {
    /// A blank sheet.
    pub fn new(width: usize, height: usize) -> Sheet {
        Sheet {
            width,
            height,
            rgb: vec![0u8; width * height * 3],
        }
    }

    /// Paint one pixel.
    pub fn set(&mut self, x: usize, y: usize, c: (u8, u8, u8)) {
        if x >= self.width || y >= self.height {
            return;
        }
        let i = (y * self.width + x) * 3;
        self.rgb[i] = c.0;
        self.rgb[i + 1] = c.1;
        self.rgb[i + 2] = c.2;
    }

    /// Fill the whole sheet with a colour.
    pub fn fill(&mut self, c: (u8, u8, u8)) {
        for y in 0..self.height {
            for x in 0..self.width {
                self.set(x, y, c);
            }
        }
    }

    /// Write the sheet as a binary PPM (P6).
    pub fn write_ppm(&self, path: &Path) -> std::io::Result<()> {
        let mut out = Vec::with_capacity(self.rgb.len() + 32);
        out.extend_from_slice(format!("P6\n{} {}\n255\n", self.width, self.height).as_bytes());
        out.extend_from_slice(&self.rgb);
        std::fs::write(path, out)
    }
}

/// Draw one panel into the sheet, with a hairline border.
pub fn draw_panel(sheet: &mut Sheet, x0: usize, y0: usize, frame: &Frame) {
    let panel = frame.panel();
    let panel_w = panel.width * SCALE;
    let panel_h = panel.height * SCALE;
    for y in 0..panel.height {
        for x in 0..panel.width {
            let c = if frame.get(x, y) {
                (255, 255, 255)
            } else {
                (0, 0, 0)
            };
            for dy in 0..SCALE {
                for dx in 0..SCALE {
                    sheet.set(x0 + x * SCALE + dx, y0 + y * SCALE + dy, c);
                }
            }
        }
    }
    // A hairline border so the panel edges are visible on a dark sheet.
    for x in 0..panel_w {
        sheet.set(x0 + x, y0.saturating_sub(1), (70, 70, 70));
        sheet.set(x0 + x, y0 + panel_h, (70, 70, 70));
    }
    for y in 0..panel_h {
        sheet.set(x0.saturating_sub(1), y0 + y, (70, 70, 70));
        sheet.set(x0 + panel_w, y0 + y, (70, 70, 70));
    }
}

/// Arrange frames on a sheet, `SHEET_COLS` per row, dark background.
///
/// E5's contact sheet is one call of this: the top row holds the hatched
/// reference, the threshold panel, the noisy hatched panel and the pulse
/// alphabet; the rows below hold the twelve pulse frames in time order.
pub fn contact_sheet(frames: &[&Frame]) -> Sheet {
    let panel = frames
        .first()
        .map(|f| f.panel())
        .unwrap_or(crate::panel::Panel::E5);
    let slot_w = panel.width * SCALE + GAP;
    let slot_h = panel.height * SCALE + GAP;
    let rows = frames.len().div_ceil(SHEET_COLS);
    let width = MARGIN * 2 + SHEET_COLS * slot_w;
    let height = MARGIN * 2 + rows * slot_h;
    let mut sheet = Sheet::new(width, height);
    sheet.fill((24, 24, 28));
    for (i, frame) in frames.iter().enumerate() {
        let col = i % SHEET_COLS;
        let row = i / SHEET_COLS;
        draw_panel(
            &mut sheet,
            MARGIN + col * slot_w,
            MARGIN + row * slot_h,
            frame,
        );
    }
    sheet
}

/// One panel as terminal text: `#` lit, `.` dark.
///
/// Kept to ASCII on purpose: it survives every terminal, pipe and patch.
pub fn ascii_panel(frame: &Frame) -> String {
    let panel = frame.panel();
    let mut s = String::new();
    for y in 0..panel.height {
        for x in 0..panel.width {
            s.push(if frame.get(x, y) { '#' } else { '.' });
        }
        s.push('\n');
    }
    s
}

/// A field as a grid of compass arrows.
///
/// The truth labels on the left; when a decoding is supplied, its arrows on
/// the right, `?` where the encoding cannot say (a saturated pulse cell
/// has lost its direction). The two grids side by side are the cheapest
/// possible legibility judgement: do they look like the same flow?
pub fn ascii_arrows(grid: &CellGrid, truth: &[u8], decoded: Option<&[Option<u8>]>) -> String {
    let arrow = |class: u8| dir_arrow(class as usize % DIR_COUNT);
    let mut s = String::new();
    match decoded {
        None => {
            for row in 0..grid.rows {
                for col in 0..grid.cols {
                    s.push(arrow(truth[grid.index(col, row)]));
                    s.push(' ');
                }
                s.push('\n');
            }
        }
        Some(decoded) => {
            for row in 0..grid.rows {
                for col in 0..grid.cols {
                    s.push(arrow(truth[grid.index(col, row)]));
                    s.push(' ');
                }
                s.push_str("   ");
                for col in 0..grid.cols {
                    let c = decoded[grid.index(col, row)];
                    match c {
                        Some(d) => {
                            s.push(arrow(d));
                            s.push(' ');
                        }
                        None => s.push_str("? "),
                    }
                }
                s.push('\n');
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panel::{Layout, Panel};

    #[test]
    fn ppm_has_the_right_header_and_size() {
        let frame = Frame::dark(Panel::E5);
        let sheet = contact_sheet(&[&frame]);
        assert_eq!(sheet.rgb.len(), sheet.width * sheet.height * 3);
        let mut out = Vec::new();
        out.extend_from_slice(format!("P6\n{} {}\n255\n", sheet.width, sheet.height).as_bytes());
        out.extend_from_slice(&sheet.rgb);
        // Round-trip through the writer.
        let path = std::env::temp_dir().join("perspect-sheet-test.ppm");
        sheet.write_ppm(&path).unwrap();
        let written = std::fs::read(&path).unwrap();
        assert_eq!(written, out);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn ascii_panel_matches_the_pixels() {
        let mut frame = Frame::dark(Panel::E5);
        frame.set(0, 0, true);
        frame.set(3, 1, true);
        let s = ascii_panel(&frame);
        let lines: Vec<&str> = s.lines().collect();
        assert_eq!(lines.len(), 13);
        assert_eq!(lines[0], "#.......");
        assert_eq!(lines[1], "...#....");
    }

    #[test]
    fn arrow_grid_shows_truth_and_decoding() {
        let grid = Layout::e5().grid;
        let truth: Vec<u8> = (0..grid.cells()).map(|i| (i % 8) as u8).collect();
        let decoded: Vec<Option<u8>> = truth
            .iter()
            .map(|&d| if d % 3 == 0 { Some(d) } else { None })
            .collect();
        let s = ascii_arrows(&grid, &truth, Some(&decoded));
        let lines: Vec<&str> = s.lines().collect();
        assert_eq!(lines.len(), grid.rows);
        assert!(lines[0].starts_with("→ ↗ ↑ ↖"), "{}", lines[0]);
        assert!(lines[0].contains("→ ? ? ↖"), "{}", lines[0]);
        let only = ascii_arrows(&grid, &truth, None);
        assert_eq!(only.lines().count(), grid.rows);
        assert!(only.starts_with("→ ↗ ↑ ↖"));
    }
}
