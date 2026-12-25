//! Converting between counts and pixels, checked; and the day it is.

use sequelizer_context::ask::Day;

/// Today, as the calendar on this Mac has it, in its own time zone.
pub fn today() -> Day {
    let now = jiff::Zoned::now();
    Day::new(
        i32::from(now.year()),
        u8::try_from(now.month()).unwrap_or(1),
        u8::try_from(now.day()).unwrap_or(1),
    )
    .unwrap_or_else(|| Day::from_unix(now.timestamp().as_second()))
}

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

/// A short wait in words: "4 s", "1 min 5 s", "3 min".
pub fn secs_said(secs: u64) -> String {
    match (secs / 60, secs % 60) {
        (0, s) => format!("{s} s"),
        (m, 0) => format!("{m} min"),
        (m, s) => format!("{m} min {s} s"),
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

/// A catalog estimate of rows, short: "~120", "~2k", "~4.0M", "~290M".
/// Exactly none is "0": an empty table is worth knowing.
pub fn approx_rows(n: u64) -> String {
    match n {
        0 => "0".to_owned(),
        1..1_000 => format!("~{n}"),
        1_000..1_000_000 => format!("~{}k", rounded(n, 1_000)),
        1_000_000..10_000_000 => format!("~{}M", tenths(n, 1_000_000)),
        10_000_000..1_000_000_000 => format!("~{}M", rounded(n, 1_000_000)),
        _ => format!("~{}B", tenths(n, 1_000_000_000)),
    }
}

/// A count, short and without the estimate's tilde: "6", "214 k",
/// "2.7 M", "48 M", "1.2 B".
pub fn compact(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{} k", rounded(n, 1_000)),
        1_000_000..10_000_000 => format!("{} M", tenths(n, 1_000_000)),
        10_000_000..1_000_000_000 => format!("{} M", rounded(n, 1_000_000)),
        _ => format!("{} B", tenths(n, 1_000_000_000)),
    }
}

/// A size on disk: "8 KB", "49.4 GB".
pub fn bytes(n: u64) -> String {
    const KB: u64 = 1 << 10;
    const MB: u64 = 1 << 20;
    const GB: u64 = 1 << 30;
    const TB: u64 = 1 << 40;
    // The next unit from 1,000 of this one: "1.0 GB", never "1024 MB".
    match n {
        0..1_000 => format!("{n} B"),
        1_000..1_000_000 => format!("{} KB", rounded(n, KB).max(1)),
        1_000_000..1_000_000_000 => format!("{} MB", tenths(n, MB)),
        1_000_000_000..1_000_000_000_000 => format!("{} GB", tenths(n, GB)),
        _ => format!("{} TB", tenths(n, TB)),
    }
}

/// `n / unit`, to the nearest whole, without overflowing.
fn rounded(n: u64, unit: u64) -> u64 {
    n / unit + u64::from(n % unit >= unit - unit / 2)
}

/// `n / unit` with one decimal, "4.0"; whole from 100 up, "131".
fn tenths(n: u64, unit: u64) -> String {
    let whole = n / unit;
    if whole >= 100 {
        return rounded(n, unit).to_string();
    }
    // The remainder is below `unit`, which is at most 2^40: times ten fits.
    let tenth = rounded((n % unit) * 10, unit);
    let (whole, tenth) = if tenth == 10 {
        (whole + 1, 0)
    } else {
        (whole, tenth)
    };
    format!("{whole}.{tenth}")
}

/// `part` of `whole`, `0..=1`: a share of a total, drawn to scale.
#[expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "a share needs no more than f32's precision"
)]
pub fn fraction(part: u64, whole: u64) -> f32 {
    if whole == 0 {
        return 0.;
    }
    (part as f64 / whole as f64).clamp(0., 1.) as f32
}

/// `part` of `most`, `0..=1`, for measures that aren't counts.
#[expect(
    clippy::cast_possible_truncation,
    reason = "clamped to 0..=1 first: f32 holds it"
)]
pub fn fraction_of(part: f64, most: f64) -> f32 {
    if most <= 0. || !part.is_finite() {
        return 0.;
    }
    (part / most).clamp(0., 1.) as f32
}

/// `text`, a number just as the server wrote it, with its thousands
/// separated; `None` where there is nothing to separate, or it is written
/// some other way (`1e+20`, `NaN`).
pub fn separated(text: &str) -> Option<String> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let sign = text.strip_suffix(digits).unwrap_or_default();
    let (whole, fraction) = digits
        .find('.')
        .and_then(|at| digits.split_at_checked(at))
        .unwrap_or((digits, ""));
    let numeric = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    if whole.len() < 4 || !numeric(whole) || !numeric(fraction.strip_prefix('.').unwrap_or("")) {
        return None;
    }
    let mut out = String::with_capacity(text.len() + whole.len() / 3);
    out.push_str(sign);
    for (at, digit) in whole.chars().enumerate() {
        if at > 0 && (whole.len() - at) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out.push_str(fraction);
    Some(out)
}

/// A measure as a figure people read: thousands grouped, two decimals
/// only when it has a fraction (`12,345.50`, `400,000`, `-3.25`).
pub fn figure(value: f64) -> String {
    let text = if value.fract() == 0. {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    };
    let (sign, digits) = text
        .strip_prefix('-')
        .map_or(("", text.as_str()), |d| ("-", d));
    let (whole, fraction) = digits
        .split_once('.')
        .map_or((digits, None), |(w, f)| (w, Some(f)));
    let grouped: String = whole
        .chars()
        .rev()
        .enumerate()
        .fold(String::new(), |mut out, (at, c)| {
            if at > 0 && at % 3 == 0 {
                out.push(',');
            }
            out.push(c);
            out
        })
        .chars()
        .rev()
        .collect();
    fraction.map_or_else(
        || format!("{sign}{grouped}"),
        |f| format!("{sign}{grouped}.{f}"),
    )
}

/// `value` of a column called `name`: a figure, but a year, a key or a
/// code as it is written (`2013`).
pub fn figure_of(name: &str, value: f64) -> String {
    if sequelizer_engine::chart::written_plain(name, value) {
        format!("{value:.0}")
    } else {
        figure(value)
    }
}

/// A round figure on a chart's scale, short: "800", "50K", "2.5M".
pub fn scaled(value: f64) -> String {
    let (by, unit) = match value.abs() {
        size if size >= 1e9 => (1e9, "B"),
        size if size >= 1e6 => (1e6, "M"),
        size if size >= 1e4 => (1e3, "K"),
        _ => return figure(value),
    };
    format!("{}{unit}", (value / by * 100.).round() / 100.)
}

/// A share of rows, 0 to 1, as the filter's values show it: a tenth of a
/// percent below ten ("6.4 %"), whole above ("78 %").
pub fn percent(share: f32) -> String {
    let p = share * 100.;
    if p < 10. {
        format!("{p:.1} %")
    } else {
        format!("{p:.0} %")
    }
}

/// `14:20`, of seconds on this Mac's clock.
pub fn clock(at: i64) -> String {
    let of_day = at.rem_euclid(86_400);
    format!("{:02}:{:02}", of_day / 3_600, of_day / 60 % 60)
}

/// How long something has gone on: "31 ms", "2.1 s", "12 s", "6 m 12 s",
/// "2 h 05 m", "3 days".
pub fn going_on(long: std::time::Duration) -> String {
    let s = long.as_secs();
    match s {
        0 => format!("{} ms", long.as_millis()),
        1..10 => format!("{s}.{} s", long.subsec_millis() / 100),
        10..60 => format!("{s} s"),
        60..3_600 => format!("{} m {:02} s", s / 60, s % 60),
        3_600..172_800 => format!("{} h {:02} m", s / 3_600, s % 3_600 / 60),
        _ => format!("{} days", s / 86_400),
    }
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

/// Days since 1970-01-01 as (year, month 1–12, day 1–31), by Howard
/// Hinnant's `civil_from_days`.
pub fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// A day, counted from 1970-01-01 on this Mac's clock, as a list's
/// heading reads it beside `today`: "Today", "Yesterday", "Monday" within
/// the week, then "8 Dec", with the year once it isn't this one.
pub fn day_heading(day: i64, today: i64) -> String {
    const WEEKDAYS: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    match today - day {
        0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        // 1970-01-01 was a Thursday.
        2..7 => usize::try_from((day + 4).rem_euclid(7))
            .ok()
            .and_then(|i| WEEKDAYS.get(i))
            .map_or_else(String::new, |name| (*name).to_owned()),
        _ => {
            let (year, month, date) = civil(day);
            let (this_year, _, _) = civil(today);
            if year == this_year {
                format!("{date} {}", month_name(month))
            } else {
                format!("{date} {} {year}", month_name(month))
            }
        }
    }
}

/// A month's short name, 1 to 12.
pub fn month_name(month: i64) -> &'static str {
    const NAMES: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    usize::try_from(month - 1)
        .ok()
        .and_then(|i| NAMES.get(i))
        .copied()
        .unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::{approx_rows, bytes, compact, fraction};

    #[test]
    fn a_clock_reads_as_one() {
        assert_eq!(clock(86_400 * 3 + 14 * 3_600 + 20 * 60 + 5), "14:20");
    }

    #[test]
    fn how_long_is_as_exact_as_it_matters() {
        let said = |ms| going_on(std::time::Duration::from_millis(ms));
        assert_eq!(said(31), "31 ms");
        assert_eq!(said(2_140), "2.1 s");
        assert_eq!(said(12_900), "12 s");
        assert_eq!(said(242_000), "4 m 02 s");
        assert_eq!(said(7_500_000), "2 h 05 m");
        assert_eq!(said(259_200_000), "3 days");
    }

    #[test]
    fn a_number_keeps_every_digit_as_its_thousands_are_separated() {
        assert_eq!(separated("58665").as_deref(), Some("58,665"));
        assert_eq!(separated("-1234567.500").as_deref(), Some("-1,234,567.500"));
        for as_it_is in [
            "999",
            "-12.5",
            "1e+20",
            "NaN",
            "-",
            "",
            "2013-01-02",
            "12,345",
        ] {
            assert_eq!(separated(as_it_is), None, "{as_it_is}");
        }
    }

    #[test]
    fn a_figure_groups_thousands_and_keeps_cents() {
        use super::figure;
        assert_eq!(figure(12_345.5), "12,345.50");
        assert_eq!(figure(400_000.), "400,000");
        assert_eq!(figure(-1_234.25), "-1,234.25");
        assert_eq!(figure(7.), "7");
        assert_eq!(figure_of("year", 2013.), "2013");
        assert_eq!(figure_of("customer_id", 10_432.), "10432");
        assert_eq!(figure_of("flights", 2013.), "2,013");
        assert_eq!(figure_of("flights_per_year", 2013.), "2,013");
        assert_eq!(figure_of("year", 336_776.), "336,776");
    }

    #[test]
    fn a_fraction_is_to_scale_and_never_divides_by_zero() {
        assert!((fraction(1, 4) - 0.25).abs() < f32::EPSILON);
        assert!(fraction(5, 0).abs() < f32::EPSILON);
        assert!((fraction(9, 4) - 1.).abs() < f32::EPSILON);
    }

    #[test]
    fn counts_read_short_without_a_tilde() {
        assert_eq!(compact(6), "6");
        assert_eq!(compact(213_700), "214 k");
        assert_eq!(compact(2_700_000), "2.7 M");
        assert_eq!(compact(48_210_000), "48 M");
        assert_eq!(compact(1_240_000_000), "1.2 B");
    }

    #[test]
    fn row_estimates_read_short() {
        assert_eq!(approx_rows(0), "0");
        assert_eq!(approx_rows(14), "~14");
        assert_eq!(approx_rows(999), "~999");
        assert_eq!(approx_rows(1_500), "~2k");
        assert_eq!(approx_rows(212_000), "~212k");
        assert_eq!(approx_rows(4_012_000), "~4.0M");
        assert_eq!(approx_rows(48_200_000), "~48M");
        assert_eq!(approx_rows(290_000_000), "~290M");
        assert_eq!(approx_rows(2_100_000_000), "~2.1B");
        assert_eq!(approx_rows(u64::MAX), "~18446744074B");
        assert_eq!(approx_rows(9_960_000), "~10.0M");
    }

    #[test]
    fn sizes_read_in_the_largest_unit_that_fits() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(8_192), "8 KB");
        assert_eq!(bytes(5 << 20), "5.0 MB");
        assert_eq!(bytes(53_042_806_784), "49.4 GB");
        assert_eq!(bytes(300 << 30), "300 GB");
        assert_eq!(bytes(u64::MAX), "16777216 TB");
        assert_eq!(bytes((1 << 30) - 1), "1.0 GB");
        assert_eq!(bytes(999_999), "977 KB");
        assert_eq!(bytes(1_000), "1 KB");
    }

    use super::*;

    #[test]
    fn waits_are_said_briefly() {
        assert_eq!(secs_said(4), "4 s");
        assert_eq!(secs_said(65), "1 min 5 s");
        assert_eq!(secs_said(180), "3 min");
    }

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

    #[test]
    fn days_are_headed_as_people_say_them() {
        // 2026-12-12 is day 20_799, a Saturday.
        let today = 20_799;
        assert_eq!(civil(today), (2026, 12, 12));
        assert_eq!(day_heading(today, today), "Today");
        assert_eq!(day_heading(today - 1, today), "Yesterday");
        assert_eq!(day_heading(today - 5, today), "Monday");
        assert_eq!(day_heading(today - 7, today), "5 Dec");
        assert_eq!(day_heading(today - 365, today), "12 Dec 2025");
    }
}
