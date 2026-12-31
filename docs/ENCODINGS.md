# Encodings — how to add your own

An encoding is half of a perspective: it turns a field's quantised labels
into frames on a panel. The other half is the layout — which cells, at
what pixel geometry. The battery grades the pair.

Every built-in encoding implements one trait, `CellEncoding`, and nothing
else is needed for the whole battery — coverage, reader trials, confusion
matrices, contrast, verdicts, magnitude grading — to work on it:

```rust
pub trait CellEncoding {
    fn name(&self) -> &'static str;           // report name
    fn frames(&self) -> usize;                // frames per field state
    fn bits_per_cell(&self) -> f64;           // info bits conveyed per cell
    fn dir_classes(&self) -> usize;           // expressible directions (0 = none)
    fn mag_groups(&self) -> Option<usize>;    // expressible magnitude groups
    fn obs_bits(&self) -> usize;               // bits in a per-cell observation
    fn render(&self, labels: &Labels, layout: &Layout) -> Vec<Frame>;
    fn cell_observation(&self, frames: &[Frame], layout: &Layout, cell: usize) -> u32;
    fn decode_dir(&self, frames: &[Frame], layout: &Layout) -> Vec<Option<u8>>;
    // provided: quantised_class / quantised_mag / quantised_truth
}
```

The three contracts that matter:

1. **`render` is pure.** Same labels and layout, same frames, every time —
   the trials and the noise channel depend on it.
2. **`cell_observation` defines the reader's world.** Whatever bits the
   observer can actually see in one cell — a 4-bit pattern, a 12-frame
   duty signature, a single majority bit — pack them into a `u32` with a
   convention you document. The battery trains its nearest-centroid
   reader over exactly these bits.
3. **Geometry must be guarded.** An alphabet drawn for 3×5 pixels will
   silently truncate inside a 2×2 cell — so renderers assert the cell
   shape they were drawn for (`expect_cells`). Keep that habit.

## The worked example: `Hatch3x3`

E5's caveat: *eight direction classes in four bits top out at Hamming
distance 2, and an 8×13 panel cannot host three-wide cells.* The 3×3
design answers with a panel that can — 4×6 cells of 3×3 pixels, a 12×18
panel — and an alphabet with twice the distance.

The alphabet is eight **lines of the affine plane AG(2,3)**: the 3×3
lattice has twelve three-point lines (3 vertical, 3 horizontal, 3 of each
diagonal slope); any two lines share at most one point, so any two glyphs
differ in at least 2·(3−1) = 4 pixels:

```
class  glyph  line           bits (row-major, b = 3y + x)
E      →      middle row     {3,4,5}
NE     ↗      "/" diagonal  {2,4,6}
N      ↑      middle column {1,4,7}
NW     ↖      "\" diagonal  {0,4,8}
W      ←      bottom row    {6,7,8}
SW     ↙      wrap "/"      {0,5,7}
S      ↓      left column   {0,3,6}
SE     ↘      wrap "\"      {1,5,6}
```

Six of the eight read as clean compass strokes. SE and SW land on the
lattice's wrap-around lines and read as staircases — the honest price of
distance 4 in nine pixels, documented rather than hidden. A unit test
enumerates all 28 pairs and pins `min_distance == 4`; the measured
accuracy at 5% noise lands at 0.968 against `hatched-2x2`'s 0.865
(`RESULTS-E6.md`, E6.3).

The implementation is ~60 lines: the eight words in `glyph::HATCH3`, a
`classify_hatch3` nearest-word decoder, and the trait impl that renders
word-per-cell and reads the cell bits back as the observation. Copy it as
a template.

## Choosing an alphabet

The design space has one law and one trade:

- **The law:** distance is capped by cell size. Eight words need
  `log2(8) = 3` bits of address, and the distance budget is
  `cell_pixels − overhead`; in practice, distance 2 at 4 pixels, 4 at 9,
  5 at 15. If your channel flips pixels at rate p, an error survives
  decoding only when ≥ d/2 pixels flip in one cell — pick d so that is
  rare, or accept the misreads and read the confusion matrix to see which
  classes eat them (E5's collapses toward E; know which way yours bends).
- **The trade:** pixels and frames are money. Distance buys accuracy and
  costs panel area; duty cycles buy magnitude resolution and cost angular
  resolution *and* frames. The `delivered bits/frame` column (expressible
  bits weighted by measured accuracy) is the exchange rate — watch it,
  not the accuracy alone.

When you have a family of candidate encodings and a fixed budget, you are
doing the `lens` job (search the gene family for the max-legible member
under budget); `perspect`'s battery is the objective function. The
roadmap item makes that search a subcommand; until then, a loop over
`evaluate` is a lens.

## Testing your encoding

The battery gives you the reader protocol for free; add the three tests
the built-ins carry:

1. **Round-trip noise-free:** render labels, decode, recover every class
   the encoding can express.
2. **Alphabet distance:** pin `min_distance` of your codebook — it is the
   number the whole noise story stands on.
3. **Saturation honesty:** if any state destroys information (pulse12's
   full-duty cells lose direction), assert `decode_dir` says `None`
   there, not a lie.
