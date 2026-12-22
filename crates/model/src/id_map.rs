//! A map from local ids, with a quicker hash than the standard one.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

/// For keys that are one of our ids. They come from our own database, so nobody can choose them
/// to make lookups slow.
pub(crate) type IdMap<K, V> = HashMap<K, V, BuildHasherDefault<IdHasher>>;

#[derive(Debug, Default)]
pub(crate) struct IdHasher(u64);

impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.write_u64(u64::from(*byte));
        }
    }

    fn write_i64(&mut self, id: i64) {
        self.write_u64(id.cast_unsigned());
    }

    fn write_u64(&mut self, value: u64) {
        // An odd constant spreads neighbouring ids over the upper bits; the map uses both ends.
        let mixed = (self.0 ^ value).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0 = mixed ^ (mixed >> 32);
    }
}
