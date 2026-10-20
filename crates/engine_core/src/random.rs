//! Portable gameplay randomness. Store a stream in a registered component or
//! resource so ordinary checkpoints preserve its exact continuation.
use serde::{Deserialize, Serialize};

/// xoshiro128** with SplitMix64 seeding. Integer arithmetic and the 24-bit float
/// projection are identical on native and Wasm. This is not a cryptographic RNG.
/// Independent streams keep cosmetic requests from consuming gameplay draws.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "[u32; 4]", into = "[u32; 4]")]
pub struct RandomStream {
    state: [u32; 4],
}

impl RandomStream {
    pub fn seeded(seed: u64) -> Self {
        let mut cursor = seed;
        let mut state = [0; 4];
        for pair in state.as_chunks_mut::<2>().0 {
            cursor = cursor.wrapping_add(0x9e3779b97f4a7c15);
            let mut bits = cursor;
            bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d049bb133111eb);
            bits ^= bits >> 31;
            pair[0] = bits as u32;
            pair[1] = (bits >> 32) as u32;
        }
        // SplitMix64 is a bijection; two distinct counter samples cannot both
        // be zero, so every seed creates a valid nonzero xoshiro state.
        Self { state }
    }

    pub fn next_u32(&mut self) -> u32 {
        let result = self.state[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let temporary = self.state[1] << 9;
        self.state[2] ^= self.state[0];
        self.state[3] ^= self.state[1];
        self.state[1] ^= self.state[2];
        self.state[0] ^= self.state[3];
        self.state[2] ^= temporary;
        self.state[3] = self.state[3].rotate_left(11);
        result
    }

    /// Uniform representable 24-bit fractions in [0, 1), never 1.
    pub fn unit_f32(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 * (1. / 16_777_216.)
    }

    /// Unbiased integer in [0, upper). Rejection avoids modulo bias.
    pub fn below(&mut self, upper: std::num::NonZeroU32) -> u32 {
        let upper = upper.get();
        let threshold = upper.wrapping_neg() % upper;
        loop {
            let sample = self.next_u32();
            if sample >= threshold {
                return sample % upper;
            }
        }
    }
}

impl TryFrom<[u32; 4]> for RandomStream {
    type Error = &'static str;
    fn try_from(state: [u32; 4]) -> Result<Self, Self::Error> {
        if state == [0; 4] {
            Err("Random stream state must not be all zero")
        } else {
            Ok(Self { state })
        }
    }
}

impl From<RandomStream> for [u32; 4] {
    fn from(stream: RandomStream) -> Self {
        stream.state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_state_and_json_continuation_are_exact() {
        let mut stream = RandomStream::try_from([1, 2, 3, 4]).unwrap();
        assert_eq!(stream.next_u32(), 11520);
        assert_eq!(stream.next_u32(), 0);
        assert_eq!(stream.next_u32(), 5927040);
        let json = serde_json::to_string(&stream).unwrap();
        let mut resumed: RandomStream = serde_json::from_str(&json).unwrap();
        for _ in 0..1000 {
            assert_eq!(stream.next_u32(), resumed.next_u32());
        }
        assert!(serde_json::from_str::<RandomStream>("[0,0,0,0]").is_err());
        assert!(serde_json::from_str::<RandomStream>("[1,2,3,4294967296]").is_err());
    }

    #[test]
    fn seeds_and_bounded_draws_are_stable() {
        for seed in [0, 1, 17, u64::MAX] {
            let mut stream = RandomStream::seeded(seed);
            let mut same = RandomStream::seeded(seed);
            for _ in 0..1000 {
                let unit = stream.unit_f32();
                assert_eq!(unit, same.unit_f32());
                assert!((0. ..1.).contains(&unit));
                let upper = std::num::NonZeroU32::new(7).unwrap();
                let integer = stream.below(upper);
                assert_eq!(integer, same.below(upper));
                assert!(integer < 7);
            }
        }
    }
}
