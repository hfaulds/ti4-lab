//! The engine's random numbers: mulberry32, as `random` in engine/helpers.ts,
//! bit for bit, so both engines roll the same dice and draw the same cards.

/// A number in [0, 1), advancing the generator state kept in the game.
pub fn random(rng: &mut i32) -> f64 {
    *rng = rng.wrapping_add(0x6d2b79f5u32 as i32);
    let mut t = *rng as u32;
    t = (t ^ (t >> 15)).wrapping_mul(t | 1);
    t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
    ((t ^ (t >> 14)) as f64) / 4294967296.0
}

/// A ten-sided die, 1 to 10.
pub fn roll_die(rng: &mut i32) -> i32 {
    (random(rng) * 10.0).floor() as i32 + 1
}

/// A shuffled copy, as `shuffle` in engine/helpers.ts.
pub fn shuffle<T: Clone>(rng: &mut i32, items: &[T]) -> Vec<T> {
    let mut result = items.to_vec();
    for i in (1..result.len()).rev() {
        let j = (random(rng) * (i as f64 + 1.0)).floor() as usize;
        result.swap(i, j);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values from the TypeScript implementation, seeded with 1.
    #[test]
    fn matches_typescript() {
        let mut rng = 1;
        let got: Vec<f64> = (0..5).map(|_| random(&mut rng)).collect();
        let want = include_str!("../tests/rng.json");
        let want: Vec<f64> = serde_json::from_str(want).unwrap();
        assert_eq!(got, want);
        assert_eq!(rng, serde_json::from_str::<Vec<i32>>(include_str!("../tests/rng-state.json")).unwrap()[0]);
    }
}
