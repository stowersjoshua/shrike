/// SplitMix64: small, and the same everywhere for the same seed. Only for spreading out retries.
#[derive(Clone, Debug)]
pub(crate) struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Somewhere between half of `whole` and all of it.
    pub fn jitter(&mut self, whole: i64) -> i64 {
        let half = whole.max(0) / 2;
        half + i64::try_from(self.next() % (half.unsigned_abs() + 1)).unwrap_or(0)
    }
}

/// The wait after this many failures in a row: doubles each time, up to `longest`, with jitter so
/// that many clients do not come back at the same moment.
pub(crate) fn backoff(rng: &mut Rng, failures: u32, first: i64, longest: i64) -> i64 {
    let whole = first.saturating_mul(1 << failures.saturating_sub(1).min(20)).min(longest);
    rng.jitter(whole).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_grow_to_a_limit_and_depend_only_on_the_seed() {
        let waits = |seed| {
            let mut rng = Rng::new(seed);
            (1..40).map(|n| backoff(&mut rng, n, 1000, 300_000)).collect::<Vec<_>>()
        };
        assert_eq!(waits(1), waits(1));
        assert_ne!(waits(1), waits(2));
        assert!((500..=1000).contains(&waits(1)[0]));
        assert!(waits(3)[20..].iter().all(|wait| (150_000..=300_000).contains(wait)));
    }
}
