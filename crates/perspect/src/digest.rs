//! Intra-agent digestion: one datum, many registrations, lazy renders.
//!
//! `[design]` — engine-0.2 spike (`perspect-engine-design.md` §3.4, §7).
//! A data point enters the digest once and is addressed by its sha256.
//! Each observer *site* registers a perspective — the tap shape plus the
//! encoding and layout, the same triple the battery grades — with a
//! presence handle (`Arc<AtomicBool>`; v1 presence is explicit open/close,
//! no OS introspection). `pull` is the whole economy of the engine: when
//! the handle is closed the site materialises **zero frames** and receives
//! a [`Render::NotPresent`] marker; when it is open the render is produced
//! by the untouched E5 pipeline and always carries its gate verdict — no
//! perspective renders unmeasured (invariant I3).
//!
//! The sha256 here is private to this module (exposed to the crate for
//! `tick`'s chain digest): std only, no deps, no unsafe.

use crate::encode::{CellEncoding, Glyph3x5, Hatch2x2, Hatch3x3, Pulse12, Threshold};
use crate::grade::{self, FrameRisk, Ladder, Report};
use crate::panel::{Frame, Layout};
use crate::tap::{self, TapShape, TimestampedRecord};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// SHA-256 round constants: the first 32 bits of the fractional parts of
/// the cube roots of the first 64 primes (derived, KAT-verified below).
const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// The content address of a datum: 32 bytes of sha256.
pub type Address = [u8; 32];

/// sha256 of a byte string — the digest engine's content address.
pub(crate) fn sha256(data: &[u8]) -> Address {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    // Padding: 0x80, zeros, 64-bit big-endian bit length, to a multiple of 64.
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut buf = data.to_vec();
    buf.push(0x80);
    while buf.len() % 64 != 56 {
        buf.push(0);
    }
    buf.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in buf.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut dd, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = dd.wrapping_add(t1);
            dd = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h = [
            h[0].wrapping_add(a),
            h[1].wrapping_add(b),
            h[2].wrapping_add(c),
            h[3].wrapping_add(dd),
            h[4].wrapping_add(e),
            h[5].wrapping_add(f),
            h[6].wrapping_add(g),
            h[7].wrapping_add(hh),
        ];
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Encode records canonically for content addressing: the count, then per
/// record `t` and every f64's bit pattern, little-endian. Bit-exact: two
/// equal record slices always digest to the same address.
fn encode_records(records: &[TimestampedRecord]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + records.len() * 40);
    out.extend_from_slice(&(records.len() as u64).to_le_bytes());
    for r in records {
        out.extend_from_slice(&r.t.to_le_bytes());
        for v in [r.x, r.y, r.vx, r.vy] {
            out.extend_from_slice(&v.to_bits().to_le_bytes());
        }
    }
    out
}

/// Which built-in encoding a site registered, as a `'static` handle.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EncodingId {
    /// `Threshold` — binary magnitude, no direction channel.
    Threshold,
    /// `Hatch2x2` — E5's odd-parity direction hatch.
    Hatch2x2,
    /// `Hatch3x3` — the AG(2,3) lattice lines.
    Hatch3x3,
    /// `Pulse12` — the twelve-frame duty cycle.
    Pulse12,
    /// `Glyph3x5` — the fallback arrows.
    Glyph3x5,
}

static ENC_THRESHOLD: Threshold = Threshold;
static ENC_HATCH2X2: Hatch2x2 = Hatch2x2;
static ENC_HATCH3X3: Hatch3x3 = Hatch3x3;
static ENC_PULSE12: Pulse12 = Pulse12;
static ENC_GLYPH3X5: Glyph3x5 = Glyph3x5;

impl EncodingId {
    /// The encoding object behind this id.
    pub fn encoding(&self) -> &'static dyn CellEncoding {
        match self {
            EncodingId::Threshold => &ENC_THRESHOLD,
            EncodingId::Hatch2x2 => &ENC_HATCH2X2,
            EncodingId::Hatch3x3 => &ENC_HATCH3X3,
            EncodingId::Pulse12 => &ENC_PULSE12,
            EncodingId::Glyph3x5 => &ENC_GLYPH3X5,
        }
    }

    /// The report name of the encoding.
    pub fn name(&self) -> &'static str {
        self.encoding().name()
    }
}

/// A registered perspective: the full address a site sees a datum through —
/// tap shape + encoding + layout (`perspect-engine-design.md` §3.4).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Perspective {
    /// The shape of the subscription.
    pub tap: TapShape,
    /// The encoding half.
    pub encoding: EncodingId,
    /// The layout half.
    pub layout: Layout,
}

impl Perspective {
    /// Assemble a perspective from its three halves.
    pub fn new(tap: TapShape, encoding: EncodingId, layout: Layout) -> Perspective {
        Perspective {
            tap,
            encoding,
            layout,
        }
    }

    /// Canonical identity bytes of the whole perspective: shape bytes,
    /// the encoding discriminant, and every grid/panel dimension as
    /// little-endian words.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = self.tap.canonical_bytes();
        out.push(match self.encoding {
            EncodingId::Threshold => 0,
            EncodingId::Hatch2x2 => 1,
            EncodingId::Hatch3x3 => 2,
            EncodingId::Pulse12 => 3,
            EncodingId::Glyph3x5 => 4,
        });
        for v in [
            self.layout.grid.cols,
            self.layout.grid.rows,
            self.layout.grid.cell_w,
            self.layout.grid.cell_h,
            self.layout.panel.width,
            self.layout.panel.height,
        ] {
            out.extend_from_slice(&(v as u64).to_le_bytes());
        }
        out
    }

    /// The perspective address: sha256 of its canonical bytes. The gate
    /// cache is keyed by it — two registrations of the same perspective
    /// (M4 review D1: "grade the ladder ONCE per registration") share one
    /// ladder, and changing any half moves the address, invalidating the
    /// old entry by construction rather than by staleness.
    pub fn address(&self) -> Address {
        sha256(&self.canonical_bytes())
    }

    /// The memo identity of the VIEW half (tap shape + grid): two sites
    /// with the same shape on the same grid tap the same Field once,
    /// regardless of which encoding they render it through (0.3 dedup).
    pub fn view_key(&self) -> [u8; 32] {
        let mut bytes = self.tap.canonical_bytes();
        for v in [
            self.layout.grid.cols,
            self.layout.grid.rows,
            self.layout.grid.cell_w,
            self.layout.grid.cell_h,
        ] {
            bytes.extend_from_slice(&(v as u64).to_le_bytes());
        }
        sha256(&bytes)
    }
}

/// A digest site: an observer lane inside the agent.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct SiteId(pub u64);

/// What a `pull` produced — or deliberately did not.
// clippy would box `View::report`, but `Render` is published API (perspect
// 0.2.0): boxing changes the public type surface every consumer
// destructures. The size difference is a deliberate API-stability trade,
// not an oversight — allowed here rather than "fixed" into a breaking
// change.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug)]
pub enum Render {
    /// The site's presence handle was closed: zero frames materialised.
    NotPresent {
        /// The site that pulled.
        site: SiteId,
        /// The datum it asked for.
        datum: Address,
    },
    /// The site was present: frames plus the gate verdict that licensed them.
    View {
        /// The site that pulled.
        site: SiteId,
        /// The datum rendered.
        datum: Address,
        /// The rendered frames.
        frames: Vec<Frame>,
        /// The battery report for this (datum, perspective) — the gate.
        report: Report,
        /// The per-frame risk pass over the field that produced this view
        /// (0.3): absent fraction, staleness, support floor, fold depth —
        /// the data-side companion of the channel-side `report`.
        risk: FrameRisk,
    },
}

impl Render {
    /// The materialised frames — empty for an absent site, by construction.
    pub fn frames(&self) -> &[Frame] {
        match self {
            Render::NotPresent { .. } => &[],
            Render::View { frames, .. } => frames,
        }
    }

    /// The gate verdict, `None` when nothing was rendered.
    pub fn verdict(&self) -> Option<grade::Verdict> {
        match self {
            Render::NotPresent { .. } => None,
            Render::View { report, .. } => Some(report.verdict),
        }
    }

    /// The full battery report, `None` when nothing was rendered.
    pub fn report(&self) -> Option<&Report> {
        match self {
            Render::NotPresent { .. } => None,
            Render::View { report, .. } => Some(report),
        }
    }

    /// The per-frame risk pass, `None` when nothing was rendered.
    pub fn risk(&self) -> Option<FrameRisk> {
        match self {
            Render::NotPresent { .. } => None,
            Render::View { risk, .. } => Some(*risk),
        }
    }

    /// Was a view materialised (was presence open)?
    pub fn materialised(&self) -> bool {
        matches!(self, Render::View { .. })
    }
}

struct Site {
    perspective: Perspective,
    presence: Arc<AtomicBool>,
    frames_materialised: u64,
}

/// The digestion table: content-addressed entries plus registered sites.
///
/// 0.3 adds the three amortization ledgers, all of them caches — none can
/// change a produced byte, every produced byte now costs less to produce:
///
/// * `gates`: the graded (encoding, layout, noise) **ladder per
///   perspective address** — the battery runs once per registration, not
///   per pull (kills D1's per-pull full battery; invalidation is keyed by
///   the perspective address).
/// * `memos`: the tapped `Field` per (datum, view key) — M sites sharing a
///   shape on a datum share ONE tap computation (kills D5's N×M
///   recomputation; byte-identity is by construction, the tap is pure).
/// * `entry_pins` + `shape_refs`: the GC ledger. An entry is pinned once
///   by its ingest; `release_datum` unpins; `gc` drops memos whose view
///   key no longer has a live registered site and evicts entries with no
///   pin and no memo (D4 — `withdraw` alone could never have shrunk the
///   table at 0.2).
#[derive(Default)]
pub struct Digest {
    entries: HashMap<Address, Vec<u8>>,
    sites: HashMap<SiteId, Site>,
    gates: HashMap<Address, Arc<Ladder>>,
    memos: HashMap<(Address, [u8; 32]), crate::field::Field>,
    shape_refs: HashMap<[u8; 32], u64>,
    entry_pins: HashMap<Address, u64>,
    batteries_built: u64,
    taps_computed: u64,
}

/// What one [`Digest::gc`] pass released.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GcReport {
    /// Cached fields dropped (their views have no live site; recomputing
    /// one on the next pull is pure, so this is cache loss, not data loss).
    pub memos_dropped: usize,
    /// Entry bytes evicted (unpinned, unmemorised, unseen).
    pub entries_evicted: usize,
}

impl Digest {
    /// An empty digestion table.
    pub fn new() -> Digest {
        Digest::default()
    }

    /// Ingest raw bytes: the address is their sha256, stored once. The
    /// first ingest of a fresh datum pins it against `gc` (0.2 kept every
    /// entry forever; 0.3 keeps them until RELEASED and garbage-collected
    /// — a caller that never touches the new API sees the old behaviour).
    pub fn ingest(&mut self, bytes: &[u8]) -> Address {
        let addr = sha256(bytes);
        if let std::collections::hash_map::Entry::Vacant(e) = self.entries.entry(addr) {
            e.insert(bytes.to_vec());
            *self.entry_pins.entry(addr).or_insert(0) += 1;
        }
        addr
    }

    /// Ingest a stream: canonically encoded records, addressed once.
    pub fn ingest_records(&mut self, records: &[TimestampedRecord]) -> Address {
        self.ingest(&encode_records(records))
    }

    /// Is this datum in the table?
    pub fn contains(&self, datum: &Address) -> bool {
        self.entries.contains_key(datum)
    }

    /// Register a site's perspective with a presence handle. Re-registering
    /// the same site replaces its perspective and resets its frame counter.
    pub fn register(
        &mut self,
        site_id: SiteId,
        perspective: Perspective,
        presence: Arc<AtomicBool>,
    ) {
        if let Some(old) = self.sites.get(&site_id) {
            let key = old.perspective.view_key();
            if let Some(n) = self.shape_refs.get_mut(&key) {
                *n = n.saturating_sub(1);
            }
        }
        *self.shape_refs.entry(perspective.view_key()).or_insert(0) += 1;
        self.sites.insert(
            site_id,
            Site {
                perspective,
                presence,
                frames_materialised: 0,
            },
        );
    }

    /// Withdraw a site: its renders stop being produced, and its view key
    /// loses one live reference (the memo it cached becomes GC-eligible
    /// once no other site shares the view).
    pub fn withdraw(&mut self, site_id: SiteId) -> bool {
        match self.sites.remove(&site_id) {
            Some(site) => {
                let key = site.perspective.view_key();
                if let Some(n) = self.shape_refs.get_mut(&key) {
                    *n = n.saturating_sub(1);
                }
                true
            }
            None => false,
        }
    }

    // ---- 0.3 caches, ledger and GC -------------------------------------

    /// How many ladders (graded perspectives) were built: one per distinct
    /// perspective address, never one per pull.
    pub fn gate_builds(&self) -> u64 {
        self.batteries_built
    }

    /// Cached perspective addresses (the ladder cache size).
    pub fn gate_cache_len(&self) -> usize {
        self.gates.len()
    }

    /// How many tap computations actually ran (the memo cache skipped the
    /// rest): M distinct views of one datum cost M, not one per pull.
    pub fn taps_computed(&self) -> u64 {
        self.taps_computed
    }

    /// Live view keys in the memo table.
    pub fn memos_len(&self) -> usize {
        self.memos.len()
    }

    /// Drop the cached ladder for one perspective (the explicit
    /// invalidation seam — re-pulling rebuilds it). Re-REGISTERING the
    /// same perspective is NOT invalidation: same address, same ladder —
    /// that is the point of keying by the perspective.
    pub fn invalidate_gate(&mut self, perspective: &Perspective) -> bool {
        self.gates.remove(&perspective.address()).is_some()
    }

    /// The current pin count of an entry (0 when unknown or released).
    pub fn entry_pin(&self, datum: &Address) -> u64 {
        self.entry_pins.get(datum).copied().unwrap_or(0)
    }

    /// Add one pin to an entry (pairs with [`release_datum`]).
    pub fn retain_datum(&mut self, datum: Address) -> u64 {
        if !self.entries.contains_key(&datum) {
            return 0;
        }
        *self.entry_pins.entry(datum).or_insert(0) += 1;
        self.entry_pin(&datum)
    }

    /// Remove one pin from an entry. At zero pins with no cached memo the
    /// entry becomes evictable by [`gc`] — the absent-all-perspectives
    /// condition of the M4 review's D4.
    pub fn release_datum(&mut self, datum: Address) -> u64 {
        match self.entry_pins.get_mut(&datum) {
            Some(n) => {
                *n = n.saturating_sub(1);
                *n
            }
            None => 0,
        }
    }

    /// One GC pass: drop memos whose view key has no live registered site
    /// (cache), then evict entries with zero pins and no remaining memo
    /// (data). Idempotent; without `release_datum` calls it never evicts
    /// data, so the 0.2 retention behaviour is the default.
    ///
    /// TAPE RETENTION (the same law one floor up): the hash-chained state
    /// tape this table feeds is append-only and its prev_hash chain
    /// cannot be compacted by rewriting entries — the family's answer is
    /// snapshot/checkpoint compaction anchored by a fleet-cert
    /// attestation of the head it replaces (design note in the README
    /// roadmap): eviction here keeps the digest economy bounded; the
    /// tape's bound is a checkpointed anchor, never a forgotten prefix.
    pub fn gc(&mut self) -> GcReport {
        let mut memos_dropped = 0usize;
        let dead: Vec<(Address, [u8; 32])> = self
            .memos
            .keys()
            .filter(|(_, view)| self.shape_refs.get(view).copied().unwrap_or(0) == 0)
            .copied()
            .collect();
        for key in dead {
            self.memos.remove(&key);
            memos_dropped += 1;
        }
        let held: std::collections::HashSet<Address> = self.memos.keys().map(|(d, _)| *d).collect();
        let dead_entries: Vec<Address> = self
            .entries
            .keys()
            .filter(|&&d| self.entry_pins.get(&d).copied().unwrap_or(0) == 0 && !held.contains(&d))
            .copied()
            .collect();
        let entries_evicted = dead_entries.len();
        for d in dead_entries {
            self.entries.remove(&d);
            self.entry_pins.remove(&d);
        }
        GcReport {
            memos_dropped,
            entries_evicted,
        }
    }

    /// Frames this site has materialised across all pulls — the laziness
    /// measure: an absent site's counter stays exactly where it was.
    pub fn site_frames(&self, site_id: SiteId) -> u64 {
        self.sites
            .get(&site_id)
            .map_or(0, |s| s.frames_materialised)
    }

    /// Pull a render for one site of one datum.
    ///
    /// `None` when the site is unregistered or the datum unknown. Otherwise:
    /// presence closed -> [`Render::NotPresent`] with zero frames and zero
    /// battery work; presence open -> tap, render, grade (the gate always
    /// rides with the frames) through the untouched 0.1 pipeline.
    pub fn pull(&mut self, datum: Address, site_id: SiteId) -> Option<Render> {
        let bytes = self.entries.get(&datum)?.clone();
        let site = self.sites.get_mut(&site_id)?;
        if !site.presence.load(Ordering::SeqCst) {
            return Some(Render::NotPresent {
                site: site_id,
                datum,
            });
        }
        let records = decode_records(&bytes)?;
        let persp = site.perspective;
        let enc = persp.encoding.encoding();
        // Memo: one tap per (datum, view). Pure function, so the cached
        // field is bit-identical to a recomputed one — dedup cannot move a
        // golden, it can only skip recomputing it (0.3, kills D5).
        let view = persp.view_key();
        let field = if let Some(f) = self.memos.get(&(datum, view)) {
            f.clone()
        } else {
            let f = tap::tap(&records, &persp.tap, &persp.layout.grid);
            self.taps_computed += 1;
            self.memos.insert((datum, view), f.clone());
            f
        };
        // Ladder: one graded battery per perspective ADDRESS (0.3, kills
        // the per-pull full battery the M4 review measured at D1).
        let paddr = persp.address();
        let ladder = if let Some(l) = self.gates.get(&paddr) {
            l.clone()
        } else {
            let l = Arc::new(Ladder::build(
                enc,
                &persp.layout,
                &grade::GradeOptions::default(),
            ));
            self.batteries_built += 1;
            self.gates.insert(paddr, l.clone());
            l
        };
        let frames = enc.render(&field.labels, &persp.layout);
        let report = grade::measure(
            enc,
            &ladder,
            &field.labels,
            &persp.layout,
            &grade::GradeOptions::default(),
        );
        let risk = FrameRisk::assess(&report, &field, &persp.tap);
        let count = frames.len() as u64;
        if let Some(site) = self.sites.get_mut(&site_id) {
            site.frames_materialised += count;
        }
        Some(Render::View {
            site: site_id,
            datum,
            frames,
            report,
            risk,
        })
    }
}

/// Decode what [`encode_records`] produced. `None` on a non-record entry
/// (a datum ingested as raw bytes cannot be tapped — it has no shape).
fn decode_records(bytes: &[u8]) -> Option<Vec<TimestampedRecord>> {
    if bytes.len() < 8 || bytes.len() % 40 != 8 {
        return None;
    }
    let n = u64::from_le_bytes(bytes[..8].try_into().ok()?) as usize;
    if n.checked_mul(40).and_then(|x| x.checked_add(8)) != Some(bytes.len()) {
        return None;
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let b = &bytes[8 + i * 40..48 + i * 40];
        let t = u64::from_le_bytes(b[..8].try_into().ok()?);
        let mut f = [0.0f64; 4];
        for (j, v) in f.iter_mut().enumerate() {
            let bits = u64::from_le_bytes(b[8 + j * 8..16 + j * 8].try_into().ok()?);
            *v = f64::from_bits(bits);
        }
        out.push(TimestampedRecord::new(t, f[0], f[1], f[2], f[3]));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(a: &Address) -> String {
        a.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn sha256_known_answer_vectors() {
        assert_eq!(
            hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn sha256_covers_block_boundaries() {
        // The 448-bit and 1e6-'a' vectors exercise every padding branch and
        // the multi-block schedule; both are the standard published KATs.
        assert_eq!(
            hex(&sha256(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(
            hex(&sha256(&[b'a'; 1_000_000])),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn records_round_trip_and_dedup_by_address() {
        let mut d = Digest::new();
        let records = [
            TimestampedRecord::new(0, 1.0, 2.0, 3.0, 4.0),
            TimestampedRecord::new(1, -1.0, 0.0, 0.5, 0.5),
        ];
        let a1 = d.ingest_records(&records);
        let a2 = d.ingest_records(&records);
        assert_eq!(a1, a2, "same content, one address");
        let other = [TimestampedRecord::new(0, 1.0, 2.0, 3.0, 4.0)];
        assert_ne!(a1, d.ingest_records(&other));
        assert_eq!(
            decode_records(&encode_records(&records)).unwrap(),
            records.to_vec()
        );
    }

    #[test]
    fn pull_requires_known_datum_and_registered_site() {
        let mut d = Digest::new();
        let records = [TimestampedRecord::new(0, 10.0, 0.0, 1.0, 0.0)];
        let datum = d.ingest_records(&records);
        let persp = Perspective::new(
            TapShape::new(1, 1, crate::tap::Reduction::Mean),
            EncodingId::Hatch2x2,
            Layout::e5(),
        );
        // Unregistered site: None.
        assert!(d.pull(datum, SiteId(9)).is_none());
        d.register(SiteId(1), persp, Arc::new(AtomicBool::new(true)));
        assert!(d.pull(datum, SiteId(1)).is_some());
        // Unknown datum: None.
        let ghost = [7u8; 32];
        assert!(d.pull(ghost, SiteId(1)).is_none());
        // Withdrawn site: None, and frames already produced stay counted zero.
        assert!(d.withdraw(SiteId(1)));
        assert!(d.pull(datum, SiteId(1)).is_none());
    }

    #[test]
    fn ladder_is_graded_once_per_perspective_not_per_pull() {
        let records = [
            TimestampedRecord::new(0, 10.0, 0.0, 1.0, 0.0),
            TimestampedRecord::new(1, 11.0, 1.0, 1.0, 0.0),
        ];
        let mut d = Digest::new();
        let datum = d.ingest_records(&records);
        let persp = Perspective::new(
            TapShape::new(1, 1, crate::tap::Reduction::Mean),
            EncodingId::Hatch2x2,
            Layout::e5(),
        );
        let live = Arc::new(AtomicBool::new(true));
        d.register(SiteId(1), persp, live.clone());
        // Same perspective, second site: same address, shared ladder.
        d.register(SiteId(2), persp, live);
        let r1 = d.pull(datum, SiteId(1)).unwrap();
        let r2 = d.pull(datum, SiteId(2)).unwrap();
        assert_eq!(
            r1.frames(),
            r2.frames(),
            "same (datum, perspective): byte-identical"
        );
        assert_eq!(d.gate_builds(), 1, "ONE battery for both sites");
        assert_eq!(d.taps_computed(), 1, "ONE tap for the shared view");
        let _ = d.pull(datum, SiteId(1));
        assert_eq!(d.gate_builds(), 1);
        assert_eq!(d.taps_computed(), 1, "memo cache: no recomputation");
        // A different shape is a different perspective address AND a
        // different view key: exactly one new computation of each —
        // M shapes cost M builds, never M per pull (D1 + D5).
        let other = Perspective::new(
            TapShape::new(2, 1, crate::tap::Reduction::Mean),
            EncodingId::Hatch2x2,
            Layout::e5(),
        );
        assert_ne!(persp.address(), other.address());
        d.register(SiteId(3), other, Arc::new(AtomicBool::new(true)));
        let r3 = d.pull(datum, SiteId(3)).unwrap();
        assert_eq!(d.gate_builds(), 2, "ladder cache is perspective-keyed");
        assert_eq!(d.taps_computed(), 2, "the new view key costs one tap");
        assert!(r3.risk().is_some(), "every view carries its risk pass now");
        // Explicit invalidation by address.
        assert!(d.invalidate_gate(&other));
        assert_eq!(d.gate_cache_len(), 1);
        assert!(!d.invalidate_gate(&other), "already gone");
    }

    #[test]
    fn gc_drops_dead_memos_and_unpinned_entries() {
        let records = [TimestampedRecord::new(0, 10.0, 0.0, 1.0, 0.0)];
        let mut d = Digest::new();
        let datum = d.ingest_records(&records);
        let persp = Perspective::new(
            TapShape::new(1, 1, crate::tap::Reduction::Mean),
            EncodingId::Hatch2x2,
            Layout::e5(),
        );
        let other = Perspective::new(
            TapShape::new(4, 2, crate::tap::Reduction::Max),
            EncodingId::Hatch2x2,
            Layout::e5(),
        );
        d.register(SiteId(1), persp, Arc::new(AtomicBool::new(true)));
        d.register(SiteId(2), other, Arc::new(AtomicBool::new(true)));
        assert!(d.pull(datum, SiteId(1)).is_some());
        assert!(d.pull(datum, SiteId(2)).is_some());
        assert_eq!(d.memos_len(), 2, "one memo per live view");
        assert_eq!(d.entry_pin(&datum), 1, "ingest pinned it");
        // Site 2's view dies: its memo becomes GC-eligible, but the entry
        // itself stays (site 1 still views the datum).
        assert!(d.withdraw(SiteId(2)));
        let g = d.gc();
        assert_eq!(g.memos_dropped, 1);
        assert_eq!(g.entries_evicted, 0);
        assert!(d.contains(&datum), "site 1 still lives — datum stays");
        // Site 1 dies and the datum is released: absent-all-perspectives
        // with no pin — evictable, and gone after gc.
        assert!(d.withdraw(SiteId(1)));
        assert_eq!(d.release_datum(datum), 0);
        let g = d.gc();
        assert_eq!(g.memos_dropped, 1);
        assert_eq!(g.entries_evicted, 1);
        assert!(!d.contains(&datum));
        // A retained datum survives the same storm.
        let datum2 = d.ingest_records(&records);
        d.retain_datum(datum2);
        assert_eq!(d.entry_pin(&datum2), 2);
        d.release_datum(datum2);
        let g = d.gc();
        assert_eq!(g.entries_evicted, 0, "one pin still held");
        d.release_datum(datum2);
        assert_eq!(d.gc().entries_evicted, 1);
    }
}
