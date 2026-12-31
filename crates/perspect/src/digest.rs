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
use crate::grade::{self, Report};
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
#[derive(Default)]
pub struct Digest {
    entries: HashMap<Address, Vec<u8>>,
    sites: HashMap<SiteId, Site>,
}

impl Digest {
    /// An empty digestion table.
    pub fn new() -> Digest {
        Digest::default()
    }

    /// Ingest raw bytes: the address is their sha256, stored once.
    pub fn ingest(&mut self, bytes: &[u8]) -> Address {
        let addr = sha256(bytes);
        self.entries.entry(addr).or_insert_with(|| bytes.to_vec());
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
        self.sites.insert(
            site_id,
            Site {
                perspective,
                presence,
                frames_materialised: 0,
            },
        );
    }

    /// Withdraw a site: its renders stop being produced.
    pub fn withdraw(&mut self, site_id: SiteId) -> bool {
        self.sites.remove(&site_id).is_some()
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
        let field = tap::tap(
            &records,
            &site.perspective.tap,
            &site.perspective.layout.grid,
        );
        let enc = site.perspective.encoding.encoding();
        let frames = enc.render(&field.labels, &site.perspective.layout);
        let report = grade::evaluate(
            enc,
            &field.labels,
            &site.perspective.layout,
            &grade::GradeOptions::default(),
        );
        let count = frames.len() as u64;
        site.frames_materialised += count;
        Some(Render::View {
            site: site_id,
            datum,
            frames,
            report,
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
}
