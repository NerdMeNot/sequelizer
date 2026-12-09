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

/// `n` and the word for it, grouped: "1 row", "4,812 rows".
pub fn count(n: u64, one: &str, many: &str) -> String {
    let word = if n == 1 { one } else { many };
    format!("{} {word}", grouped(n))
}

/// `n` with thousands separated: 4812 as "4,812".
pub fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let len = digits.len();
    digits.chars().enumerate().fold(
        String::with_capacity(len + len / 3),
        |mut out, (i, digit)| {
            if i > 0 && (len - i).is_multiple_of(3) {
                out.push(',');
            }
            out.push(digit);
            out
        },
    )
}

/// A duration the way people say it: milliseconds under ten seconds, then
/// seconds with one decimal.
pub fn duration(took: std::time::Duration) -> String {
    let ms = took.as_millis();
    if ms < 10_000 {
        format!("{} ms", grouped(u64::try_from(ms).unwrap_or(u64::MAX)))
    } else {
        format!("{}.{} s", ms / 1000, (ms % 1000) / 100)
    }
}

/// How long ago `at` was, the way people say it.
pub fn ago(now: u64, at: u64) -> String {
    let seconds = now.saturating_sub(at);
    match seconds {
        0..60 => "just now".to_owned(),
        60..3_600 => format!("{} min ago", seconds / 60),
        3_600..86_400 => format!("{} h ago", seconds / 3_600),
        86_400..172_800 => "yesterday".to_owned(),
        _ => format!("{} days ago", seconds / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_grouped_in_thousands() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(4_812), "4,812");
        assert_eq!(grouped(1_000_000), "1,000,000");
        assert_eq!(count(1, "row", "rows"), "1 row");
        assert_eq!(count(48_117_703, "row", "rows"), "48,117,703 rows");
    }

    #[test]
    fn durations_read_as_people_say_them() {
        use std::time::Duration;
        assert_eq!(duration(Duration::from_millis(9)), "9 ms");
        assert_eq!(duration(Duration::from_millis(9_999)), "9,999 ms");
        assert_eq!(duration(Duration::from_millis(12_480)), "12.4 s");
    }
}
