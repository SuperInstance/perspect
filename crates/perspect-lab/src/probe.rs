//! The real `spasim` probes: ship states recorded out of the universe itself.
//!
//! `probe` is E5's ring, ported line-for-line, so the E5 field reproduces
//! bit-exactly. `twin_rings`, `scatter` and `duel` are the E6.2 field
//! family — the answer to E5's caveat "the field is one snapshot of one
//! probe": a friendly ring is not a battle, and neither is a counter-rotating
//! pair of rings, an incoherent scatter, or two approaching fleets. Every
//! sample here is `[real]` — read back out of the `spasim` universe, never
//! re-derived from equations.

use spasim::commands::Action;
use spasim::math3::{Heading, Vec3};
use spasim::model::{EntityRef, Team};
use spasim::sim::Universe;

use perspect::field::Sample;
use perspect::rng::Rng;

/// Number of ships in every probe.
pub const AGENTS: usize = 8;

/// Ring radius in world units (E5's).
pub const RING_RADIUS: f64 = 4000.0;

/// Ticks recorded (E5's).
pub const TICKS: u32 = 120;

/// The pinned seed of the reproducible E5 probe.
pub const SEED: u64 = 19_740_301;

/// Record every ship's position and velocity after a tick.
fn record(u: &mut Universe, slots: &[spasim::sim::AgentId], samples: &mut Vec<Sample>) {
    for &id in slots {
        let obs = u.observe(id, false);
        if let Some(p) = obs.position {
            let h = Heading {
                ro: obs.heading.0,
                thta: obs.heading.1,
            };
            let r = obs.motion.1;
            let f = h.forward();
            samples.push(Sample {
                x: p.x,
                y: p.y,
                vx: f.x * r,
                vy: f.y * r,
            });
        }
    }
}

/// E5's probe, unchanged: eight ships sign on, form a ring of radius 4000
/// and fly it, steered along the tangent each tick.
///
/// Ships 0, 3 and 6 cruise at `r = 1`; the others accelerate once to
/// `r = 10`, so the field has two real speed populations.
pub fn probe(seed: u64) -> Vec<Sample> {
    let mut u = Universe::new(seed);

    let mut slots = Vec::new();
    for i in 0..AGENTS {
        let team = if i % 2 == 0 {
            Team::Aggstroms
        } else {
            Team::Fouriers
        };
        let id = u
            .sign_on(team, &format!("probe-{i}"), i as u64)
            .expect("sign-on");
        slots.push(id);
    }

    for (i, &id) in slots.iter().enumerate() {
        let phi = 2.0 * core::f64::consts::PI * (i as f64) / AGENTS as f64;
        let p = Vec3::new(RING_RADIUS * phi.cos(), RING_RADIUS * phi.sin(), 0.0);
        u.common
            .set_position(EntityRef::ship(id), Some(p.to_array()));
        u.common
            .set_position(EntityRef::base(id), Some([p.x + 5000.0, p.y, p.z]));
    }

    let mut samples = Vec::with_capacity(AGENTS * TICKS as usize);
    for t in 0..TICKS {
        for (i, &id) in slots.iter().enumerate() {
            // Ships 0, 3 and 6 cruise at r = 1; the others accelerate once to
            // r = 10, so the field has two real speed populations.
            let want: u32 = if i % 3 == 0 { 0 } else { 1 };
            let level: i8 = if t < want { 1 } else { 0 };
            u.apply(id, &Action::Accelerate { kind: None, level })
                .expect("accelerate");

            let pos = u
                .common
                .position(EntityRef::ship(id))
                .expect("ship position");
            let phi = pos[1].atan2(pos[0]);
            let thta = phi.to_degrees() + 90.0;
            u.apply(
                id,
                &Action::SetHeading {
                    ro: Some(90.0),
                    thta: Some(thta),
                },
            )
            .expect("set heading");
        }
        u.tick();
        record(&mut u, &slots, &mut samples);
    }

    samples
}

/// The pinned probe every E5-reproduction artefact is built from.
pub fn pinned_probe() -> Vec<Sample> {
    probe(SEED)
}

/// Two counter-rotating rings: the gradient stress test.
///
/// Four ships circle a ring at x = -2600, four at x = +2600, radius 2000,
/// steered to opposite rotations. The panel's left and right halves see
/// opposite swirls, so adjacent-cell gradients point against each other
/// where the two flows meet — the encoding must carry sign, not just energy.
pub fn twin_rings(seed: u64) -> Vec<Sample> {
    let mut u = Universe::new(seed);
    let mut slots = Vec::new();
    for i in 0..AGENTS {
        let team = if i % 2 == 0 {
            Team::Aggstroms
        } else {
            Team::Fouriers
        };
        let id = u
            .sign_on(team, &format!("twin-{i}"), i as u64)
            .expect("sign-on");
        slots.push(id);
    }

    const CENTRE: [(f64, f64); 2] = [(-2600.0, 0.0), (2600.0, 0.0)];
    const RADIUS: f64 = 2000.0;
    for (i, &id) in slots.iter().enumerate() {
        let ring = i / 4;
        let k = i % 4;
        let phi = 2.0 * core::f64::consts::PI * (k as f64) / 4.0;
        let (cx, cy) = CENTRE[ring];
        let p = Vec3::new(cx + RADIUS * phi.cos(), cy + RADIUS * phi.sin(), 0.0);
        u.common
            .set_position(EntityRef::ship(id), Some(p.to_array()));
        u.common
            .set_position(EntityRef::base(id), Some([cx + 2600.0, cy, 0.0]));
    }

    let mut samples = Vec::with_capacity(AGENTS * TICKS as usize);
    for t in 0..TICKS {
        for (i, &id) in slots.iter().enumerate() {
            let level: i8 = if t < 1 { 1 } else { 0 };
            u.apply(id, &Action::Accelerate { kind: None, level })
                .expect("accelerate");
            let pos = u
                .common
                .position(EntityRef::ship(id))
                .expect("ship position");
            let (cx, _) = CENTRE[i / 4];
            let phi = pos[1].atan2(pos[0] - cx);
            // Ring 0 turns one way, ring 1 the other.
            let thta = phi.to_degrees() + if i / 4 == 0 { 90.0 } else { -90.0 };
            u.apply(
                id,
                &Action::SetHeading {
                    ro: Some(90.0),
                    thta: Some(thta),
                },
            )
            .expect("set heading");
        }
        u.tick();
        record(&mut u, &slots, &mut samples);
    }
    samples
}

/// An incoherent scatter: the floor case.
///
/// Eight ships at pseudo-random positions with pseudo-random headings,
/// each accelerating once. There is no flow to read — the field is the
/// superposition of unrelated velocities, and the battery has to say so.
pub fn scatter(seed: u64) -> Vec<Sample> {
    let mut rng = Rng::new(seed ^ 0x5ca1_ab1e);
    let mut u = Universe::new(seed);

    let mut slots = Vec::new();
    for i in 0..AGENTS {
        let team = if i % 2 == 0 {
            Team::Aggstroms
        } else {
            Team::Fouriers
        };
        let id = u
            .sign_on(team, &format!("scatter-{i}"), i as u64)
            .expect("sign-on");
        slots.push(id);
    }

    let mut headings = Vec::new();
    for &id in &slots {
        let x = rng.next_f64() * 6000.0 - 3000.0;
        let y = rng.next_f64() * 6000.0 - 3000.0;
        let thta = rng.next_f64() * 360.0;
        headings.push(thta);
        let p = Vec3::new(x, y, 0.0);
        u.common
            .set_position(EntityRef::ship(id), Some(p.to_array()));
        u.common
            .set_position(EntityRef::base(id), Some([x, y + 500.0, 0.0]));
    }

    let mut samples = Vec::with_capacity(AGENTS * TICKS as usize);
    for t in 0..TICKS {
        for (i, &id) in slots.iter().enumerate() {
            // Two speed populations again: every third ship cruises.
            let want: u32 = if i % 3 == 0 { 0 } else { 1 };
            let level: i8 = if t < want { 1 } else { 0 };
            u.apply(id, &Action::Accelerate { kind: None, level })
                .expect("accelerate");
            u.apply(
                id,
                &Action::SetHeading {
                    ro: Some(90.0),
                    thta: Some(headings[i]),
                },
            )
            .expect("set heading");
        }
        u.tick();
        record(&mut u, &slots, &mut samples);
    }
    samples
}

/// Two approaching fleets: the duel.
///
/// Four ships start on the west side, four on the east, each steering
/// toward the far side every tick and accelerating once — two streams
/// pointing at each other, the anisotropic worst case a friendly ring
/// never exercises.
pub fn duel(seed: u64) -> Vec<Sample> {
    let mut u = Universe::new(seed);

    let mut slots = Vec::new();
    for i in 0..AGENTS {
        let team = if i % 2 == 0 {
            Team::Aggstroms
        } else {
            Team::Fouriers
        };
        let id = u
            .sign_on(team, &format!("duel-{i}"), i as u64)
            .expect("sign-on");
        slots.push(id);
    }

    for (i, &id) in slots.iter().enumerate() {
        let east = i / 4 == 1;
        let x = if east { 4000.0 } else { -4000.0 };
        let y = (i % 4) as f64 * 2000.0 - 3000.0;
        let p = Vec3::new(x, y, 0.0);
        u.common
            .set_position(EntityRef::ship(id), Some(p.to_array()));
        u.common
            .set_position(EntityRef::base(id), Some([x, y, 0.0]));
    }

    let mut samples = Vec::with_capacity(AGENTS * TICKS as usize);
    for t in 0..TICKS {
        for (i, &id) in slots.iter().enumerate() {
            let want: u32 = if i % 3 == 0 { 0 } else { 1 };
            let level: i8 = if t < want { 1 } else { 0 };
            u.apply(id, &Action::Accelerate { kind: None, level })
                .expect("accelerate");
            // Steer toward the far side: west ships aim east, east ships west.
            let pos = u
                .common
                .position(EntityRef::ship(id))
                .expect("ship position");
            let target_x = if i / 4 == 0 { 4000.0 } else { -4000.0 };
            let thta = (0.0f64).atan2(target_x - pos[0]).to_degrees();
            u.apply(
                id,
                &Action::SetHeading {
                    ro: Some(90.0),
                    thta: Some(thta),
                },
            )
            .expect("set heading");
        }
        u.tick();
        record(&mut u, &slots, &mut samples);
    }
    samples
}

/// One probe: a display name and the run function.
pub type Probe = (&'static str, fn(u64) -> Vec<Sample>);

/// Every probe in the E6.2 field family, with its display name.
pub fn family() -> Vec<Probe> {
    vec![
        ("ring (E5)", probe as fn(u64) -> Vec<Sample>),
        ("twin-rings", twin_rings),
        ("scatter", scatter),
        ("duel", duel),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probes_are_deterministic_in_their_seed() {
        assert_eq!(probe(SEED), probe(SEED));
        assert_eq!(twin_rings(SEED), twin_rings(SEED));
        assert_eq!(scatter(SEED), scatter(SEED));
        assert_eq!(duel(SEED), duel(SEED));
    }

    #[test]
    fn every_probe_records_every_ship() {
        for (_, run) in family() {
            let samples = run(SEED);
            assert_eq!(samples.len(), AGENTS * TICKS as usize, "no ship was lost");
        }
    }
}
