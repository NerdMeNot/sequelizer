//! A chart's scale and its labels: round steps a person reads at a glance,
//! and moments said as short as they can be told apart. No drawing.

/// The scale a chart's values are drawn against. It always holds zero, so
/// a column's length is its value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Axis {
    pub from: f64,
    pub to: f64,
    step: f64,
}

/// The most lines a chart is ruled with, over its base.
const LINES: f64 = 4.;

impl Axis {
    /// The scale that holds `values`, ruled at 1, 2 or 5 times a power of
    /// ten.
    #[must_use]
    pub fn of(values: impl IntoIterator<Item = f64>) -> Self {
        let (least, most) = values
            .into_iter()
            .filter(|v| v.is_finite())
            .fold((0_f64, 0_f64), |(a, b), v| (a.min(v), b.max(v)));
        let span = most - least;
        if span <= 0. || !span.is_finite() {
            return Self {
                from: 0.,
                to: 1.,
                step: 1.,
            };
        }
        let rough = span / LINES;
        let power = 10_f64.powf(rough.log10().floor());
        let step = [1., 2., 5., 10.]
            .into_iter()
            .map(|times| times * power)
            .find(|step| *step >= rough * (1. - 1e-9))
            .unwrap_or(rough);
        Self {
            from: (least / step).floor() * step,
            to: (most / step).ceil() * step,
            step,
        }
    }

    /// Where the scale is ruled, from the bottom, each with its place
    /// between 0 and 1.
    pub fn ticks(&self) -> impl Iterator<Item = (f64, f64)> + '_ {
        (0_u8..=12)
            .map(|at| f64::from(at).mul_add(self.step, self.from))
            .take_while(|value| *value <= self.step.mul_add(0.01, self.to))
            // A step's rounding never shows as "-0" or "0.30000000000000004".
            .map(|value| {
                let value = if value.abs() < self.step * 1e-6 {
                    0.
                } else {
                    value
                };
                (value, self.place(value))
            })
    }

    /// Where `value` falls between the bottom (0) and the top (1).
    #[must_use]
    pub fn place(&self, value: f64) -> f64 {
        ((value - self.from) / (self.to - self.from)).clamp(0., 1.)
    }
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// A moment as the server writes one, read as far as a label needs.
struct Moment<'a> {
    year: &'a str,
    month: usize,
    day: u8,
    /// `09:30`, unless it is midnight.
    time: Option<&'a str>,
}

fn moment(text: &str) -> Option<Moment<'_>> {
    let year = text.get(..4)?;
    let month: usize = text.get(5..7)?.parse().ok()?;
    let day = match text.get(8..10) {
        Some(day) => day.parse().ok()?,
        None => 1,
    };
    let time = text.get(11..16).filter(|time| *time != "00:00");
    (1..=12).contains(&month).then_some(Moment {
        year,
        month,
        day,
        time,
    })
}

/// A series' moments as its labels: years alone, months (the year with
/// January and the first), days, or times, by what tells them apart. A
/// value that isn't a moment is said as it is.
#[must_use]
pub fn moments<'a>(texts: impl IntoIterator<Item = &'a str> + Clone) -> Vec<String> {
    let all = |holds: fn(&Moment<'_>) -> bool| {
        texts
            .clone()
            .into_iter()
            .filter_map(moment)
            .all(|m| holds(&m))
    };
    let whole_days = all(|m| m.time.is_none());
    let months = whole_days && all(|m| m.day == 1);
    let years = months && all(|m| m.month == 1);
    texts
        .into_iter()
        .enumerate()
        .map(|(at, text)| {
            let Some(m) = moment(text) else {
                return text.to_owned();
            };
            let month = MONTHS.get(m.month - 1).copied().unwrap_or_default();
            if years {
                m.year.to_owned()
            } else if months && (at == 0 || m.month == 1) {
                format!("{month} {}", m.year)
            } else if months {
                month.to_owned()
            } else if let Some(time) = m.time.filter(|_| !whole_days) {
                format!("{} {month} {time}", m.day)
            } else {
                format!("{} {month}", m.day)
            }
        })
        .collect()
}

/// The least room between two names under a chart.
const BETWEEN: f32 = 8.;

/// The names there is `room` for, one of every few, each with its place in
/// `names`: none touches the next. A day's month is said only where it
/// changes (`26 Oct`, `2 Nov`, `9`). `wide` says how wide a name is drawn:
/// in the middle of its place, or as near it as the edges let it be.
#[must_use]
pub fn fitting<S: AsRef<str>>(
    names: &[S],
    room: f32,
    wide: impl Fn(&str) -> f32,
) -> Vec<(usize, &str)> {
    // Counts stay far below where an `f32` stops being exact.
    let count = |n: usize| f32::from(u16::try_from(n).unwrap_or(u16::MAX));
    let slot = room / count(names.len().max(1));
    let least = wide("0") + BETWEEN;
    let left = |(at, name): (usize, &str)| {
        let middle = (count(at) + 0.5) * slot;
        (middle - wide(name) / 2.).min(room - wide(name)).max(0.)
    };
    let fits = |shown: &[(usize, &str)]| {
        shown.windows(2).all(|two| match two {
            [one, next] => left(*one) + wide(one.1) + BETWEEN <= left(*next),
            _ => true,
        })
    };
    (1..=names.len())
        // Not even a single letter each fits any closer.
        .skip_while(|every| count(*every) * slot < least)
        .map(|every| said_once(names, every))
        .find(|shown| fits(shown))
        .unwrap_or_default()
}

/// One of `every` name, a day's month left out where the one before says it.
fn said_once<S: AsRef<str>>(names: &[S], every: usize) -> Vec<(usize, &str)> {
    let day = |name: &str| name.bytes().all(|b| b.is_ascii_digit());
    let mut month = "";
    names
        .iter()
        .map(AsRef::as_ref)
        .enumerate()
        .step_by(every)
        .map(|(at, name)| match name.split_once(' ') {
            Some((first, of)) if day(first) && of == month => (at, first),
            Some((_, of)) => {
                month = of;
                (at, name)
            }
            None => (at, name),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_under_a_chart_never_touch() {
        let wide = |name: &str| f32::from(u8::try_from(name.chars().count()).unwrap()) * 6.;
        let weeks = ["5 Oct", "12 Oct", "19 Oct", "26 Oct", "2 Nov", "9 Nov"];
        let said = |room| {
            fitting(&weeks, room, wide)
                .into_iter()
                .map(|(_, name)| name)
                .collect::<Vec<_>>()
        };
        assert_eq!(said(240.), ["5 Oct", "12", "19", "26", "2 Nov", "9"]);
        assert_eq!(said(120.), ["5 Oct", "19", "2 Nov"], "one of every two");
        assert_eq!(said(40.), ["5 Oct"], "one alone always fits");
        assert_eq!(said(0.), Vec::<&str>::new());
        assert_eq!(fitting(&[""; 0], 100., wide), []);
        // The first is moved in from the edge, towards the next.
        let days: Vec<String> = (12..=30).map(|day| format!("{day} Nov")).collect();
        let shown = fitting(&days, 160., wide);
        let second = shown[1].0;
        assert!(
            shown[0].1 == "12 Nov" && second * 160 / 19 >= 40,
            "{shown:?}"
        );
        // Two days at different times are different names.
        let times = ["16 Nov 09:30", "16 Nov 10:30"];
        assert_eq!(fitting(&times, 400., wide), [(0, times[0]), (1, times[1])]);
        let many: Vec<String> = (0..2_000).map(|n| n.to_string()).collect();
        let shown = fitting(&many, 200., wide);
        assert!((3..=12).contains(&shown.len()), "{}", shown.len());
    }

    fn ticks(values: &[f64]) -> Vec<f64> {
        let axis = Axis::of(values.iter().copied());
        axis.ticks().map(|(value, _)| value).collect()
    }

    #[test]
    fn a_scale_is_ruled_in_round_steps_and_holds_every_value() {
        assert_eq!(ticks(&[41., 96., 112.]), [0., 50., 100., 150.]);
        assert_eq!(ticks(&[4., 1.]), [0., 1., 2., 3., 4.]);
        assert_eq!(ticks(&[3_667., 4_278.]), [0., 2_000., 4_000., 6_000.]);
        for values in [
            vec![0.03, 0.11],
            vec![7.5e9, 1.],
            vec![-30., 80.],
            vec![1e-7, 2e-7],
        ] {
            let axis = Axis::of(values.iter().copied());
            let ruled = axis.ticks().count();
            assert!((2..=7).contains(&ruled), "{values:?}: {ruled}");
            assert!(values.iter().all(|v| axis.from <= *v && *v <= axis.to));
        }
    }

    #[test]
    fn losses_fall_below_a_zero_line() {
        let axis = Axis::of([-30., 80.]);
        assert!(axis.from <= -30.);
        assert!(axis.ticks().any(|(value, _)| value == 0.));
        assert!(axis.place(-30.) < axis.place(0.));
    }

    #[test]
    fn nothing_to_scale_is_still_a_scale() {
        for values in [vec![], vec![0., 0.], vec![f64::NAN]] {
            let axis = Axis::of(values);
            assert_eq!((axis.from, axis.to), (0., 1.));
        }
    }

    #[test]
    fn moments_say_only_what_tells_them_apart() {
        assert_eq!(
            moments(["2026-11-16 00:00:00+00", "2026-11-23 00:00:00+00"]),
            ["16 Nov", "23 Nov"]
        );
        assert_eq!(
            moments(["2026-11-01", "2026-12-01", "2027-01-01"]),
            ["Nov 2026", "Dec", "Jan 2027"]
        );
        assert_eq!(moments(["2026-11", "2026-12"]), ["Nov 2026", "Dec"]);
        assert_eq!(moments(["2025-01-01", "2026-01-01"]), ["2025", "2026"]);
        assert_eq!(
            moments(["2026-11-16 09:30:00", "2026-11-16 00:00:00"]),
            ["16 Nov 09:30", "16 Nov"]
        );
        // Not a date after all, and nothing breaks on it.
        assert_eq!(
            moments(["2026-99-01", "", "ünï"]),
            ["2026-99-01", "", "ünï"]
        );
    }
}
