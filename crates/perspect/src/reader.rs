//! The reader under test: a nearest-centroid classifier over per-cell bitmaps.
//!
//! E5's reader, generalized only in the observation width (E5 fixed it at
//! 15 bits; the per-encoding observation is 1, 4, 12, 9 or 15 bits here,
//! and bits an encoding never sets contribute nothing to any distance, so
//! the results are identical).

/// A nearest-centroid classifier: one mean bit vector per class it knows.
///
/// Trained on `(observation, class)` pairs; `classify` returns the class
/// whose centroid is nearest in squared distance. Ties go to the class
/// that appears first in the training stream, which — because training
/// pushes classes in ascending order — is the lowest class index, exactly
/// as E5's tie rule behaved.
#[derive(Clone, Debug)]
pub struct Reader {
    centroids: Vec<(u8, Vec<f64>)>,
}

impl Reader {
    /// Train the reader from `(observation, truth class)` pairs.
    pub fn train(pairs: &[(u32, u8)], obs_bits: usize) -> Reader {
        let mut sums = vec![vec![0.0f64; obs_bits]; 256];
        let mut counts = [0usize; 256];
        for (obs, class) in pairs {
            let c = *class as usize;
            if c >= 256 {
                continue;
            }
            counts[c] += 1;
            for (b, sum) in sums[c].iter_mut().enumerate() {
                *sum += f64::from((obs >> b) & 1);
            }
        }
        let mut centroids = Vec::new();
        for c in 0..256 {
            if counts[c] == 0 {
                continue;
            }
            let n = counts[c] as f64;
            centroids.push((c as u8, sums[c].iter().map(|s| s / n).collect()));
        }
        Reader { centroids }
    }

    /// The number of classes the reader learned.
    pub fn classes(&self) -> usize {
        self.centroids.len()
    }

    /// The class the reader assigns to one observation.
    pub fn classify(&self, obs: u32) -> Option<u8> {
        let mut best_class: Option<u8> = None;
        let mut best_d = f64::INFINITY;
        for (class, centroid) in &self.centroids {
            let mut d = 0.0f64;
            for (b, centre) in centroid.iter().enumerate() {
                let diff = f64::from((obs >> b) & 1) - centre;
                d += diff * diff;
            }
            if d < best_d {
                best_d = d;
                best_class = Some(*class);
            }
        }
        best_class
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_taught_pattern_classifies_to_its_own_class() {
        let pairs = vec![(0b0101u32, 2u8), (0b0101, 2), (0b1010, 5), (0b1010, 5)];
        let r = Reader::train(&pairs, 4);
        assert_eq!(r.classify(0b0101), Some(2));
        assert_eq!(r.classify(0b1010), Some(5));
    }

    #[test]
    fn ties_go_to_the_lowest_taught_class() {
        // 0b01 is equidistant between class 1 (00) and class 9 (11): the
        // class that trained first — the lower index — wins.
        let pairs = vec![(0u32, 1u8), (3u32, 9)];
        let r = Reader::train(&pairs, 2);
        assert_eq!(r.classify(0b01), Some(1));
    }

    #[test]
    fn noisy_patterns_stay_near_their_centroid() {
        let pairs = vec![
            (0u32, 0u8),
            (0, 0),
            (0, 0),
            (0b1111, 1),
            (0b1111, 1),
            (0b1111, 1),
        ];
        let r = Reader::train(&pairs, 4);
        // One flip off the all-zero word is still nearest to class 0.
        assert_eq!(r.classify(0b1000), Some(0));
    }

    #[test]
    fn untaught_classes_are_absent() {
        let r = Reader::train(&[(1u32, 3u8)], 4);
        assert_eq!(r.classes(), 1);
        assert_eq!(r.classify(1), Some(3));
        assert_eq!(r.classify(2), Some(3));
    }
}
