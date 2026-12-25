//! A range of numbers as people type it: `10 to 50`, `over 100`, `<= 5`.

/// One end of a range: the number as typed, without its commas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bound {
    pub number: Box<str>,
    /// Whether the number itself is in it.
    pub with: bool,
}

/// What a figure is held between; one end may be open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bounds {
    pub low: Option<Bound>,
    pub high: Option<Bound>,
}

/// Words before a number, whether it is the low end, and whether the number
/// itself counts. The longer first, where one begins another.
const BEFORE: &[(&str, bool, bool)] = &[
    (">=", true, true),
    ("<=", false, true),
    (">", true, false),
    ("<", false, false),
    ("more than ", true, false),
    ("less than ", false, false),
    ("at least ", true, true),
    ("at most ", false, true),
    ("over ", true, false),
    ("above ", true, false),
    ("under ", false, false),
    ("below ", false, false),
    ("from ", true, true),
    ("up to ", false, true),
];

/// The same, said after it.
const AFTER: &[(&str, bool)] = &[
    (" or more", true),
    (" or over", true),
    (" or less", false),
    (" or under", false),
    ("+", true),
];

impl Bounds {
    /// `None` where it isn't a range: a number alone is a value.
    #[must_use]
    pub fn said(text: &str) -> Option<Self> {
        let text = text.trim().to_lowercase();
        let one = |low: bool, with: bool, number: &str| {
            let bound = Some(Bound {
                number: number_of(number)?,
                with,
            });
            Some(if low {
                Self {
                    low: bound,
                    high: None,
                }
            } else {
                Self {
                    low: None,
                    high: bound,
                }
            })
        };
        between(&text)
            .or_else(|| {
                BEFORE
                    .iter()
                    .find_map(|(word, low, with)| one(*low, *with, text.strip_prefix(word)?))
            })
            .or_else(|| {
                AFTER
                    .iter()
                    .find_map(|(word, low)| one(*low, true, text.strip_suffix(word)?))
            })
    }

    /// As a person would say it: "10 to 50", "over 100", "5 or less".
    #[must_use]
    pub fn says(&self) -> String {
        match (&self.low, &self.high) {
            (Some(low), Some(high)) => format!("{} to {}", low.number, high.number),
            (Some(low), None) if low.with => format!("{} or more", low.number),
            (Some(low), None) => format!("over {}", low.number),
            (None, Some(high)) if high.with => format!("{} or less", high.number),
            (None, Some(high)) => format!("under {}", high.number),
            (None, None) => String::new(),
        }
    }
}

/// `10 to 50`, `between 10 and 50`, `10-50`, `10..50`: both ends in it, the
/// smaller first however it was typed.
fn between(text: &str) -> Option<Bounds> {
    let text = text.strip_prefix("from ").unwrap_or(text);
    let halves = match text.strip_prefix("between ") {
        Some(rest) => rest.split_once(" and "),
        None => text
            .split_once(" to ")
            .or_else(|| text.split_once(".."))
            .or_else(|| text.split_once('\u{2013}'))
            // A dash that isn't the first number's own sign.
            .or_else(|| {
                let at = text.char_indices().skip(1).find(|(_, c)| *c == '-')?.0;
                Some((text.get(..at)?, text.get(at + 1..)?))
            }),
    };
    let (first, second) = halves?;
    let (first, second) = (number_of(first)?, number_of(second)?);
    let value = |number: &str| number.parse::<f64>().ok();
    let (low, high) = if value(&first)? <= value(&second)? {
        (first, second)
    } else {
        (second, first)
    };
    let bound = |number| Some(Bound { number, with: true });
    Some(Bounds {
        low: bound(low),
        high: bound(high),
    })
}

fn number_of(text: &str) -> Option<Box<str>> {
    let plain: String = text.trim().chars().filter(|c| *c != ',').collect();
    let digits = plain.strip_prefix('-').unwrap_or(&plain);
    let is_one = digits.starts_with(|c: char| c.is_ascii_digit())
        && digits.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && plain.parse::<f64>().is_ok();
    is_one.then(|| plain.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_is_read_as_people_type_it() {
        for (typed, says) in [
            ("10 to 50", "10 to 50"),
            ("50 to 10", "10 to 50"),
            ("10-50", "10 to 50"),
            ("-10-50", "-10 to 50"),
            ("-10 - -5", "-10 to -5"),
            ("1..2.5", "1 to 2.5"),
            ("Between 1,000 and 2,000", "1000 to 2000"),
            ("over 100", "over 100"),
            ("> 100", "over 100"),
            (">=100", "100 or more"),
            ("100+", "100 or more"),
            ("at least 7", "7 or more"),
            ("under -5", "under -5"),
            ("5 or less", "5 or less"),
            ("from 3", "3 or more"),
        ] {
            let read = Bounds::said(typed).unwrap_or_else(|| panic!("{typed}"));
            assert_eq!(read.says(), says, "{typed}");
            // What it says is read back as the same.
            assert_eq!(Bounds::said(says), Some(read), "{says}");
        }
    }

    #[test]
    fn anything_else_is_no_range() {
        for typed in [
            "",
            "10",
            "-10",
            "to",
            "a to b",
            "over",
            "over the top",
            "2026-10-05",
            "10 to",
            "1.2.3 to 4",
            "> 1); DROP TABLE x",
            "\u{2013}5",
            "inf+",
        ] {
            assert_eq!(Bounds::said(typed), None, "{typed}");
        }
    }
}
