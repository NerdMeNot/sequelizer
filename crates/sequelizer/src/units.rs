//! Converting between counts and pixels, checked.

/// `n` as a pixel count.
#[expect(
    clippy::cast_precision_loss,
    reason = "line and column counts stay far below 2^24, where f32 is exact"
)]
pub fn px_of(n: usize) -> f32 {
    n as f32
}

/// A non-negative pixel ratio as an index, clamped to `0..=max` first.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is finite, floored and clamped into 0..=max before the cast"
)]
pub fn index_of(value: f32, max: usize) -> usize {
    let value = value.floor();
    if !value.is_finite() || value <= 0.0 {
        0
    } else if value >= px_of(max) {
        max
    } else {
        value as usize
    }
}
