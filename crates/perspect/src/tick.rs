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
}
