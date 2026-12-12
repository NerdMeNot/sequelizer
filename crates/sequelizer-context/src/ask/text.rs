//! Words as a question and a database's values are compared: case,
//! accents, punctuation and simple plurals set aside, then close spellings
//! scored by shared three-letter pieces, with edits as the tie-break.

/// `text` as it is compared: lower case, accents folded, everything but
/// letters and digits a single space, each word singular.
#[must_use]
pub fn normal(text: &str) -> String {
    let flat: String = text
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| if c.is_alphanumeric() { fold(c) } else { ' ' })
        .collect();
    flat.split_whitespace()
        .map(singular)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The normal words of `text`.
#[must_use]
pub fn words(text: &str) -> Vec<String> {
    normal(text)
        .split(' ')
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A letter without its accent, for the accents Latin scripts use most.
fn fold(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ę' | 'ě' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'ī' => 'i',
        'ñ' | 'ń' | 'ň' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' => 'o',
        'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' => 'u',
        'ý' | 'ÿ' => 'y',
        'š' | 'ś' | 'ß' => 's',
        'ž' | 'ź' | 'ż' => 'z',
        'ł' => 'l',
        'ř' => 'r',
        other => other,
    }
}

/// A word without its plural ending: "categories" → "category",
/// "shirts" → "shirt"; "glass", "status" and short words stay.
fn singular(word: &str) -> String {
    if word.chars().count() <= 3 || word.chars().any(|c| c.is_ascii_digit()) {
        return word.to_owned();
    }
    if let Some(stem) = word.strip_suffix("ies") {
        return format!("{stem}y");
    }
    if word.ends_with("ss") || word.ends_with("us") || word.ends_with("is") {
        return word.to_owned();
    }
    word.strip_suffix('s').unwrap_or(word).to_owned()
}

/// How alike two normal texts are, from 0 to 1: the share of their
/// three-letter pieces they have in common (Dice's coefficient).
#[must_use]
pub fn likeness(a: &str, b: &str) -> f32 {
    if a == b {
        return 1.;
    }
    let (ours, theirs) = (pieces(a), pieces(b));
    let total = ours.len() + theirs.len();
    if total == 0 {
        return 0.;
    }
    let shared = ours.iter().filter(|piece| theirs.contains(piece)).count();
    share(2 * shared, total)
}

/// The three-letter pieces of `text`, each word padded so its start and
/// end count, without repeats.
fn pieces(text: &str) -> Vec<[char; 3]> {
    let mut all: Vec<[char; 3]> = text
        .split(' ')
        .filter(|w| !w.is_empty())
        .flat_map(|word| {
            let padded: Vec<char> = std::iter::once(' ')
                .chain(std::iter::once(' '))
                .chain(word.chars())
                .chain(std::iter::once(' '))
                .collect();
            padded
                .windows(3)
                .filter_map(|w| <[char; 3]>::try_from(w).ok())
                .collect::<Vec<_>>()
        })
        .collect();
    all.sort_unstable();
    all.dedup();
    all
}

/// `part` of `whole` as a fraction, for counts far below a float's
/// precision.
pub(crate) fn share(part: usize, whole: usize) -> f32 {
    let as_float = |n: usize| u16::try_from(n).map_or_else(|_| f32::from(u16::MAX), f32::from);
    if whole == 0 {
        return 0.;
    }
    as_float(part) / as_float(whole)
}

/// The fewest single-letter changes that turn `a` into `b`.
#[must_use]
pub fn edits(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut above: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut row = Vec::with_capacity(b.len() + 1);
        row.push(i + 1);
        for (j, cb) in b.iter().enumerate() {
            let replace = above.get(j).copied().unwrap_or(usize::MAX) + usize::from(ca != *cb);
            let delete = above.get(j + 1).copied().unwrap_or(usize::MAX) + 1;
            let insert = row.last().copied().unwrap_or(usize::MAX) + 1;
            row.push(replace.min(delete).min(insert));
        }
        above = row;
    }
    above.last().copied().unwrap_or(0)
}

/// Whether two normal texts are close spellings of one another: alike
/// enough, or a letter apart in a word long enough for that to be a typo.
#[must_use]
pub fn close(a: &str, b: &str) -> bool {
    const ALIKE: f32 = 0.6;
    let joined = |text: &str| text.replace(' ', "");
    if a == b || joined(a) == joined(b) {
        return true;
    }
    let shortest = a.chars().count().min(b.chars().count());
    likeness(a, b) >= ALIKE || (shortest >= 5 && edits(a, b) <= 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_accents_punctuation_and_plurals_are_set_aside() {
        assert_eq!(normal("T-Shirts"), "t shirt");
        assert_eq!(normal("  Café   Crème "), "cafe creme");
        assert_eq!(normal("Categories"), "category");
        assert_eq!(normal("glass status bus"), "glass status bus");
        assert_eq!(normal("Notorious B.I.G."), "notorious b i g");
        assert_eq!(normal("Q4 2026"), "q4 2026");
    }

    #[test]
    fn close_spellings_match_and_different_words_dont() {
        assert!(close(&normal("tshirt"), &normal("T-Shirts")));
        assert!(close("clothing", "clothng"));
        assert!(close("sportswear", "sportwear"));
        assert!(!close("shoe", "shirt"));
        assert!(!close("web", "app"));
        assert_eq!(edits("kitten", "sitting"), 3);
        assert!((likeness("clothing", "clothing") - 1.).abs() < f32::EPSILON);
    }
}
