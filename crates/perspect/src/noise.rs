//! The noise channel: per-pixel bit-flips on a render.
//!
//! E5's model, unchanged: every panel pixel of every frame flips with
//! probability `p`, and the draws happen in a fixed scan order (frames in
//! order, then y, then x), so the noise on a render is a function of the
//! seed alone.

use crate::panel::Frame;
use crate::rng::Rng;

/// A noisy copy of a render: every panel pixel flips with probability `p`.
pub fn apply_noise(frames: &[Frame], p: f64, rng: &mut Rng) -> Vec<Frame> {
    let mut out = frames.to_vec();
    for frame in out.iter_mut() {
        let panel = frame.panel();
        for y in 0..panel.height {
            for x in 0..panel.width {
                if rng.next_f64() < p {
                    frame.set(x, y, !frame.get(x, y));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_changes_the_render_but_not_its_shape() {
        let mut f = Frame::dark(crate::panel::Panel::E5);
        f.set(0, 0, true);
        f.set(3, 7, true);
        let mut rng = Rng::new(11);
        let noisy = apply_noise(&[f.clone()], 0.5, &mut rng);
        assert_eq!(noisy.len(), 1);
        assert!(noisy[0].count_on() > 0);
        assert_ne!(noisy[0], f);
    }

    #[test]
    fn noise_is_a_function_of_the_seed() {
        let f = {
            let mut f = Frame::dark(crate::panel::Panel::E5);
            f.set(2, 3, true);
            f
        };
        let a = apply_noise(std::slice::from_ref(&f), 0.3, &mut Rng::new(99));
        let b = apply_noise(std::slice::from_ref(&f), 0.3, &mut Rng::new(99));
        assert_eq!(a, b);
        let c = apply_noise(&[f], 0.3, &mut Rng::new(100));
        assert_ne!(a, c);
    }

    #[test]
    fn zero_noise_is_identity() {
        let mut f = Frame::dark(crate::panel::Panel::E5);
        f.set(1, 1, true);
        let out = apply_noise(&[f.clone()], 0.0, &mut Rng::new(5));
        assert_eq!(out[0], f);
    }
}
