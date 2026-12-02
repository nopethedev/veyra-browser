//! A small hasher for the interpreter's map keys.
//!
//! Every identifier lookup and every property read goes through a map keyed by
//! a short string. `RandomState`'s SipHash-1-3 costs more than the lookup it
//! protects at this key size, so the interpreter's hot maps use an FxHash-style
//! multiply-xor instead. It is not a defence against adversarial keys, which is
//! the right trade for an engine that already parses untrusted input into
//! typed structures: property and binding maps never see attacker-chosen hash
//! collisions that matter more than parse time does.

use std::hash::{BuildHasherDefault, Hasher};

const SEED: u64 = 0x517c_c1b7_2722_0a95;

#[derive(Default, Clone, Copy)]
pub struct FastHasher(u64);

impl FastHasher {
    #[inline]
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(SEED);
    }
}

impl Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            let word = u64::from_le_bytes(chunk.try_into().expect("chunk is eight bytes"));
            self.add(word);
        }
        let rest = chunks.remainder();
        if !rest.is_empty() {
            let mut buf = [0u8; 8];
            buf[..rest.len()].copy_from_slice(rest);
            self.add(u64::from_le_bytes(buf));
        }
        self.add(bytes.len() as u64);
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add(i as u64);
    }

    #[inline]
    fn write_u16(&mut self, i: u16) {
        self.add(i as u64);
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add(i as u64);
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add(i);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add(i as u64);
    }
}

pub type FastBuildHasher = BuildHasherDefault<FastHasher>;
pub type FastMap<K, V> = std::collections::HashMap<K, V, FastBuildHasher>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::hash::{Hash, Hasher};

    #[test]
    fn hashes_without_colliding_on_short_keys() {
        let mut seen = std::collections::HashSet::new();
        for key in ["a", "b", "ab", "ba", "props", "state", "setState", "children", "$$typeof", "type"] {
            let mut h = FastHasher::default();
            key.hash(&mut h);
            assert!(seen.insert(h.finish()), "collision on {key}");
        }
        // The same key hashes the same way twice, or lookups would never hit.
        let mut a = FastHasher::default();
        let mut b = FastHasher::default();
        "children".hash(&mut a);
        "children".hash(&mut b);
        assert_eq!(a.finish(), b.finish());
    }
}
