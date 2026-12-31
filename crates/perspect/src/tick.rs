//! The united tick: hybrid-logical-clock stamps and a skew-tolerant sequence.
//!
//! `[design]` — engine-0.2 spike (`perspect-engine-design.md` §3.1, §7).
//! The tick function carries world state and its digest only — never a
//! viewpoint (invariant I1). A tick is `(hlc_time, seq, state_digest)`;
//! ordering is HLC ordering, not wall-clock ordering, so a node whose wall
//! clock reads −474.7 days (experiment #8's uno-q2 factory epoch) is legal
//! input: merges never correct a wall hint, they only take the maximum and
//! bump the counter, keeping every emitted stamp strictly after everything
//! the merger had seen.
//!
//! 0.3 adds the other half of the freshness story (M4 review B1/A3, prior
//! art P4 — Flink watermarks): `Watermark`, which defines `now` as the min
//! over ACTIVE producers of their last acknowledged tick — not the chain
//! head, not any node's wall clock — and `admit`, which refuses
//! past-stamped ticks entry into closed windows instead of letting a
//! −474.7 d epoch silently reorder history when consumers join epochs.

/// A hybrid logical clock stamp: `(wall_hint, counter, node)`.
///
/// The wall hint is a *hint*, not an authority: ordering is the total
/// lexicographic order on `(wall_hint, counter, node)`, and [`HlcStamp::merge`]
/// guarantees the result is strictly greater than both operands while
/// counters last — skew-tolerant by construction, with no clock correction.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct HlcStamp {
    /// The node's wall clock at emit time (any unit the fleet picks — the
    /// engine only compares it), in experiment #8's terms: milliseconds.
    pub wall_hint: u64,
    /// Logical tie-breaker, bumped on every merge/emit at equal wall hint.
    pub counter: u32,
    /// The emitting node — the totality guarantee: no two nodes share it.
    pub node: u64,
}

impl HlcStamp {
    /// A fresh stamp for `node` at wall hint `wall_hint`.
    pub fn now(node: u64, wall_hint: u64) -> HlcStamp {
        HlcStamp {
            wall_hint,
            counter: 0,
            node,
        }
    }

    /// The standard HLC merge (no physical-time authority): the new wall hint
    /// is `max(local, remote)`, the counter is the winner's counter (or the
    /// max of both on a tie) plus one, and the node stays local.
    ///
    /// The result is strictly greater than both operands in the total order
    /// unless the counter saturates at `u32::MAX`.
    pub fn merge(&self, remote: &HlcStamp) -> HlcStamp {
        let (wall_hint, counter) = if self.wall_hint == remote.wall_hint {
            (
                self.wall_hint,
                self.counter.max(remote.counter).saturating_add(1),
            )
        } else if self.wall_hint > remote.wall_hint {
            (self.wall_hint, self.counter.saturating_add(1))
        } else {
            (remote.wall_hint, remote.counter.saturating_add(1))
        };
        HlcStamp {
            wall_hint,
            counter,
            node: self.node,
        }
    }
}

/// One commit of world state on the united tick.
///
/// `seq` is the position in the united sequence (assigned by [`unite`]),
/// `state_digest` is the sha256 of the state-delta payload (`[design]`: the
/// tape is the chain, the tick addresses a prefix).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Tick {
    /// The HLC stamp the producer emitted. Never rewritten by merging.
    pub hlc: HlcStamp,
    /// Index in the united sequence after [`unite`]; 0 before.
    pub seq: u64,
    /// Content digest of the state commit (sha256, see `crate::digest`).
    pub state_digest: [u8; 32],
}

impl Tick {
    /// A tick carrying `state_digest`, emitted by `node` at `wall_hint`.
    pub fn new(node: u64, wall_hint: u64, state_digest: [u8; 32]) -> Tick {
        Tick {
            hlc: HlcStamp::now(node, wall_hint),
            seq: 0,
            state_digest,
        }
    }
}

/// Order a batch of ticks into the one united sequence: total order on the
/// HLC stamps, then `seq = 0..`. Arrival order is irrelevant — the same
/// set of stamps always unites to the same ordered vector, skew or not.
pub fn unite(ticks: &[Tick]) -> Vec<Tick> {
    let mut out = ticks.to_vec();
    out.sort_by_key(|t| t.hlc);
    for (i, t) in out.iter_mut().enumerate() {
        t.seq = i as u64;
    }
    out
}

/// The verdict of [`Watermark::ingest`] for one freshly arrived stamp.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Arrived {
    /// In order (or within the lateness grace): enters its windows.
    OnTime,
    /// Stamped behind the closed line: must not silently enter history.
    Late,
}

/// The freshness watermark: `now` as the min over active producers.
///
/// Each producer acknowledges the highest stream tick it has emitted (in
/// whatever unit the stream calls time — the engine only compares it, same
/// convention as `HlcStamp::wall_hint`). `now()` is the MINIMUM over the
/// active set: no window can be declared closed past the slowest live
/// producer, so a partitioned or stalled producer pins `now` exactly like
/// a Flink watermark — a past-stamped node can freeze freshness, but can
/// never inject past records into closed windows (that is [`admit`] /
/// [`crate::tap::tap_governed`], never the merged order).
///
/// A producer that leaves must be [`retired`](Watermark::retire): retiring
/// it lifts the pin (its last ack stops counting toward the min). Leaving a
/// −474.7 d node ACTIVE pins `now` at its ancient head — the correct
/// refusal to close; forgetting to retire a decommissioned node is the
/// correct liveness bug to file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Watermark {
    heads: std::collections::BTreeMap<u64, u64>,
}

impl Watermark {
    /// A watermark with no active producers: `now()` is `None`.
    pub fn new() -> Watermark {
        Watermark::default()
    }

    /// Record that `producer` has emitted everything through tick `t`
    /// (per-producer monotone: an ack below the head is a no-op). Returns
    /// true when `now()` could have moved (the min holder advanced).
    pub fn ack(&mut self, producer: u64, t: u64) -> bool {
        let before = self.now();
        let head = self.heads.entry(producer).or_insert(0);
        if t > *head {
            *head = t;
        }
        self.now() != before
    }

    /// `now`: the minimum acknowledged tick over active producers, `None`
    /// while no producer is active — a daemon must not invent a head.
    pub fn now(&self) -> Option<u64> {
        self.heads.values().min().copied()
    }

    /// The last tick `producer` acknowledged.
    pub fn producer_head(&self, producer: u64) -> Option<u64> {
        self.heads.get(&producer).copied()
    }

    /// How many producers are active (pinning the min).
    pub fn active(&self) -> usize {
        self.heads.len()
    }

    /// Remove a producer from the active set; returns its last head.
    pub fn retire(&mut self, producer: u64) -> Option<u64> {
        self.heads.remove(&producer)
    }

    /// The closed line for a shape with this lateness allowance: tick `t`
    /// is in a closed window iff `t < closed_at(lateness)`.
    /// `None` while no producer is active.
    pub fn closed_at(&self, allowed_lateness: u64) -> Option<u64> {
        self.now().map(|n| n.saturating_sub(allowed_lateness))
    }

    /// Arrival gate (the daemon's per-record seam, M4 review B1): judge a
    /// freshly arriving stamp from `producer` against the closed line
    /// BEFORE this arrival moves anything. On-time arrivals advance the
    /// producer head and enter their windows; a stamp below the line —
    /// the −474.7 d shape, a replayed old log, a mixed-epoch source —
    /// comes back [`Arrived::Late`] and must be dropped-with-metric or
    /// superseded by policy, never silently inserted (`tap_governed` is
    /// the replay-side guard, `Lateness` the shared policy).
    pub fn ingest(&mut self, producer: u64, t: u64, allowed_lateness: u64) -> Arrived {
        if self.is_closed(t, allowed_lateness) {
            return Arrived::Late;
        }
        self.ack(producer, t);
        Arrived::OnTime
    }

    /// Is tick `t` behind the closed line for this lateness allowance?
    pub fn is_closed(&self, t: u64, allowed_lateness: u64) -> bool {
        self.closed_at(allowed_lateness).is_some_and(|c| t < c)
    }
}

/// The ledger of [`admit`]: what entered the united sequence and what was
/// refused as closed-window territory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Admission {
    /// Accepted ticks, already ordered by [`unite`].
    pub kept: Vec<Tick>,
    /// Ticks refused because their stamp is behind the closed line.
    pub refused: Vec<Tick>,
}

impl Admission {
    /// The count of refused past-stamped ticks.
    pub fn late_dropped(&self) -> usize {
        self.refused.len()
    }
}

/// Unite a tick batch under a watermark: ticks whose `wall_hint` is behind
/// the closed line never enter (they are returned in `refused`, not
/// silently appended). The kept set is united exactly as [`unite`] — the
/// 0.2 order bytes are untouched for any tick that was admitted.
pub fn admit(ticks: &[Tick], watermark: &Watermark, allowed_lateness: u64) -> Admission {
    match watermark.closed_at(allowed_lateness) {
        None => Admission {
            kept: unite(ticks),
            refused: Vec::new(),
        },
        Some(closed) => {
            let mut kept = Vec::new();
            let mut refused = Vec::new();
            for t in ticks {
                if t.hlc.wall_hint < closed {
                    refused.push(*t);
                } else {
                    kept.push(*t);
                }
            }
            Admission {
                kept: unite(&kept),
                refused,
            }
        }
    }
}

/// The hash-chain digest of a united sequence: fold sha256 over
/// `(prev_digest, hlc, seq, state_digest)` in sequence order.
///
/// Permutation-invariant for any arrival order of the same tick set — the
/// chain is keyed by the united order, not by who talked first.
pub fn united_digest(ticks: &[Tick]) -> [u8; 32] {
    let ordered = unite(ticks);
    let mut head = [0u8; 32];
    for t in &ordered {
        let mut buf = Vec::with_capacity(32 + 20 + 8 + 32);
        buf.extend_from_slice(&head);
        buf.extend_from_slice(&t.hlc.wall_hint.to_le_bytes());
        buf.extend_from_slice(&t.hlc.counter.to_le_bytes());
        buf.extend_from_slice(&t.hlc.node.to_le_bytes());
        buf.extend_from_slice(&t.seq.to_le_bytes());
        buf.extend_from_slice(&t.state_digest);
        head = crate::digest::sha256(&buf);
    }
    head
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(node: u64, wall: u64, counter: u32) -> HlcStamp {
        HlcStamp {
            wall_hint: wall,
            counter,
            node,
        }
    }

    #[test]
    fn ordering_is_total_lexicographic() {
        // (wall, counter, node): the field order of the struct is the order.
        assert!(stamp(0, 1, 0) < stamp(0, 2, 0));
        assert!(stamp(0, 1, 9) < stamp(0, 1, 10));
        // counter sorts before node: a higher counter wins any node id.
        assert!(stamp(2, 1, 0) < stamp(1, 1, 10));
        // Distinct nodes make the order total (no ties).
        let a = stamp(1, 5, 3);
        let b = stamp(2, 5, 3);
        assert!(a != b && (a < b) != (b < a));
    }

    #[test]
    fn merge_never_corrects_a_far_ahead_wall_hint() {
        // Experiment #8's clocks in ms: Thor at the real epoch, uno-q1 +0.343 s
        // ahead, uno-q2 at its −474.7 d factory epoch. Thor merging with q1
        // takes q1's larger hint and bumps the counter; q1's stamp is not
        // rewritten, Thor's is not "fixed" to real time — the hint wins.
        let thor = stamp(1, 1_767_138_000_000, 0);
        let q1 = stamp(2, 1_767_138_000_343, 0);
        let q2 = stamp(3, 1_767_138_000_000 - 41_011_840_200, 0);
        let m = thor.merge(&q1);
        assert_eq!((m.wall_hint, m.counter), (1_767_138_000_343, 1));
        assert!(m > q1);
        // q2, 474.7 days behind, can never stall the merged line: the merge
        // keeps Thor's hint and stays strictly ahead of q2 trivially.
        let m2 = thor.merge(&q2);
        assert_eq!((m2.wall_hint, m2.counter), (1_767_138_000_000, 1));
        assert!(m2 > thor && m2 > q2);
    }

    #[test]
    fn merge_takes_the_max_wall_and_bumps_the_counter() {
        let local = stamp(1, 1_767_138_000_000, 7);
        let far_behind = stamp(2, 1_767_138_000_000 - 41_011_840_200, 3); // −474.7 d
        let m = local.merge(&far_behind);
        assert_eq!((m.wall_hint, m.counter, m.node), (1_767_138_000_000, 8, 1));
        assert!(m > local && m > far_behind);
        // No correction happened: the operands are untouched.
        assert_eq!(far_behind.wall_hint, 1_767_138_000_000 - 41_011_840_200);
    }

    #[test]
    fn merge_on_equal_walls_uses_the_max_counter() {
        let a = stamp(1, 100, 4);
        let b = stamp(2, 100, 9);
        assert_eq!(a.merge(&b), stamp(1, 100, 10));
        assert_eq!(b.merge(&a), stamp(2, 100, 10));
    }

    #[test]
    fn unite_is_permutation_invariant() {
        let ticks: Vec<Tick> = [
            (1u64, 900u64),
            (2, 1_767_138_343),
            (3, 1_767_138_000_000 - 41_011_840_200),
        ]
        .iter()
        .enumerate()
        .map(|(i, &(node, wall))| {
            let mut d = [0u8; 32];
            d[0] = i as u8;
            Tick::new(node, wall, d)
        })
        .collect();
        let mut reversed = ticks.clone();
        reversed.reverse();
        let a = unite(&ticks);
        let b = unite(&reversed);
        assert_eq!(a, b);
        assert_eq!(united_digest(&ticks), united_digest(&reversed));
        assert_eq!(a.iter().map(|t| t.seq).collect::<Vec<_>>(), vec![0, 1, 2]);
    }

    #[test]
    fn watermark_now_is_the_min_over_active_producers() {
        let mut w = Watermark::new();
        assert_eq!(w.now(), None, "no producers, no invented head");
        w.ack(1, 100);
        w.ack(2, 90);
        w.ack(3, 140);
        assert_eq!(w.now(), Some(90), "the slowest live producer pins now");
        // A per-producer-regressing ack is a no-op (monotone heads).
        assert!(!w.ack(3, 50));
        assert_eq!(w.now(), Some(90));
        // The slow one advances: the min follows, never the max.
        assert!(w.ack(2, 120));
        assert_eq!(w.now(), Some(100));
        // Retiring it lifts its pin.
        assert_eq!(w.retire(2), Some(120));
        assert_eq!(w.now(), Some(100));
        assert_eq!(w.active(), 2);
        // Closed line + lateness band.
        assert_eq!(w.closed_at(0), Some(100));
        assert_eq!(w.closed_at(30), Some(70));
        assert!(w.is_closed(69, 30) && !w.is_closed(70, 30));
    }

    #[test]
    fn admit_refuses_past_stamped_ticks_never_reorders_them_in() {
        // The −474.7 d shape: q2's ticks carry an ancient wall hint while
        // Thor and q1 have closed windows far ahead.
        let thor_wall: u64 = 1_767_138_000_000;
        let mut w = Watermark::new();
        w.ack(1, thor_wall);
        w.ack(2, thor_wall + 343);
        let q2 = thor_wall - 41_011_840_200;
        let ancient: Vec<Tick> = (0..3u64)
            .map(|i| {
                let mut d = [0u8; 32];
                d[0] = 3;
                d[31] = i as u8;
                Tick::new(3, q2 + i, d)
            })
            .collect();
        let fresh: Vec<Tick> = (0..3u64)
            .map(|i| {
                let mut d = [0u8; 32];
                d[0] = 1;
                d[31] = i as u8;
                Tick::new(1, thor_wall + i, d)
            })
            .collect();
        let mut batch = fresh.clone();
        batch.extend(ancient.iter().copied());
        let a = admit(&batch, &w, 0);
        assert_eq!(a.refused.len(), 3, "all of q2 is closed territory");
        assert_eq!(a.kept, unite(&fresh), "the kept order is the 0.2 order");
        // No silent insertion: the united sequence of the kept set is
        // IDENTICAL to what the same ticks unite to without the ancient
        // block in the input at all.
        let permuted: Vec<Tick> = batch.iter().rev().copied().collect();
        let b = admit(&permuted, &w, 0);
        assert_eq!(a.kept, b.kept, "admission is arrival-order free");
        let mut ar = a.refused.clone();
        let mut br = b.refused.clone();
        ar.sort_by_key(|x| x.hlc);
        br.sort_by_key(|x| x.hlc);
        assert_eq!(ar, br, "the same refusals, any arrival order");
        // With q2's ancient head INSIDE the grace band, admission is
        // allowed — bounded lateness, not a rejection wall.
        let lenient = admit(&batch, &w, 41_011_840_200);
        assert!(lenient.refused.is_empty());
    }

    #[test]
    fn admit_without_producers_keeps_everything_united_0_2_style() {
        let ticks = vec![Tick::new(1, 5, [0u8; 32]), Tick::new(2, 1, [1u8; 32])];
        let a = admit(&ticks, &Watermark::new(), 0);
        assert!(a.refused.is_empty());
        assert_eq!(a.kept, unite(&ticks));
    }
}
