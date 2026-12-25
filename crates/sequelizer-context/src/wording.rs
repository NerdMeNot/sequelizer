//! Which words of a line changed, to show a change at a glance. No IO.

use std::ops::Range;

/// The most pairs of words compared: past that, all of it is shown as
/// changed.
const PAIRS: usize = 40_000;

/// The parts of `before` that `after` lost, and those `after` gained, each
/// as bytes of its own text, whole words at a time.
#[must_use]
pub fn differ(before: &str, after: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let (old, new) = (words(before), words(after));
    if old.len().saturating_mul(new.len()) > PAIRS {
        return (whole(before), whole(after));
    }
    let same = common(
        &old.iter().map(|r| &before[r.clone()]).collect::<Vec<_>>(),
        &new.iter().map(|r| &after[r.clone()]).collect::<Vec<_>>(),
    );
    let left = |words: &[Range<usize>], kept: &[usize], text: &str| {
        let changed = words
            .iter()
            .enumerate()
            .filter(|(at, _)| !kept.contains(at))
            .map(|(_, word)| word.clone());
        joined(changed, text)
    };
    let (kept_old, kept_new): (Vec<usize>, Vec<usize>) = same.into_iter().unzip();
    (left(&old, &kept_old, before), left(&new, &kept_new, after))
}

fn whole(text: &str) -> Vec<Range<usize>> {
    std::iter::once(0..text.len())
        .filter(|all| !all.is_empty())
        .collect()
}

/// Every word, and every other mark on its own.
fn words(text: &str) -> Vec<Range<usize>> {
    let of_word = |c: char| c.is_alphanumeric() || c == '_';
    text.char_indices()
        .filter(|(_, c)| !c.is_whitespace())
        .fold(Vec::new(), |mut words: Vec<Range<usize>>, (at, c)| {
            let end = at + c.len_utf8();
            let goes_on = of_word(c) && text[..at].ends_with(of_word);
            match words.last_mut() {
                Some(word) if goes_on => word.end = end,
                _ => words.push(at..end),
            }
            words
        })
}

/// The longest run of words both have in the same order: where each is in
/// one and in the other.
fn common(old: &[&str], new: &[&str]) -> Vec<(usize, usize)> {
    // How many words are in common from each place in one and the other to
    // their ends: a row for each word of `old`, and one past the last.
    let mut rows = vec![vec![0_u32; new.len() + 1]];
    for was in old.iter().rev() {
        let below = rows.last().map_or(&[][..], |row| row);
        let mut row = vec![0; new.len() + 1];
        for (j, now) in new.iter().enumerate().rev() {
            let longest = if was == now {
                at(below, j + 1) + 1
            } else {
                at(below, j).max(at(&row, j + 1))
            };
            if let Some(place) = row.get_mut(j) {
                *place = longest;
            }
        }
        rows.push(row);
    }
    rows.reverse();
    let from = |i: usize, j: usize| rows.get(i).map_or(0, |row| at(row, j));
    let (mut i, mut j) = (0, 0);
    let mut pairs = Vec::new();
    while let (Some(was), Some(now)) = (old.get(i), new.get(j)) {
        if was == now {
            pairs.push((i, j));
            i += 1;
            j += 1;
        } else if from(i + 1, j) >= from(i, j + 1) {
            i += 1;
        } else {
            j += 1;
        }
    }
    pairs
}

fn at(row: &[u32], place: usize) -> u32 {
    row.get(place).copied().unwrap_or(0)
}

/// Changed words with nothing but room between them, as one part.
fn joined(changed: impl Iterator<Item = Range<usize>>, text: &str) -> Vec<Range<usize>> {
    changed.fold(Vec::new(), |mut parts: Vec<Range<usize>>, word| {
        match parts.last_mut() {
            Some(part) if text[part.end..word.start].trim().is_empty() => part.end = word.end,
            _ => parts.push(word),
        }
        parts
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(before: &str, after: &str) -> (Vec<String>, Vec<String>) {
        let (lost, gained) = differ(before, after);
        let of = |text: &str, parts: Vec<Range<usize>>| {
            parts.into_iter().map(|p| text[p].to_owned()).collect()
        };
        (of(before, lost), of(after, gained))
    }

    #[test]
    fn only_the_words_that_changed_are_marked() {
        assert_eq!(
            told("What was paid, in cents", "What was paid back, in euros"),
            (
                vec!["cents".to_owned()],
                vec!["back".to_owned(), "euros".to_owned()]
            )
        );
        assert_eq!(told("the same", "the same"), (vec![], vec![]));
    }

    #[test]
    fn words_side_by_side_are_one_part_and_letters_are_never_split() {
        let (lost, gained) = told("Größe in Metern", "Länge der Straße in Metern");
        assert_eq!(lost, ["Größe"]);
        assert_eq!(gained, ["Länge der Straße"]);
        let (lost, gained) = told("", "日本 円");
        assert_eq!((lost.len(), gained), (0, vec!["日本 円".to_owned()]));
    }

    #[test]
    fn a_very_long_text_is_marked_whole() {
        let long = "a b ".repeat(400);
        let (lost, gained) = differ(&long, &long[2..]);
        assert_eq!(lost, vec![0..long.len()]);
        assert_eq!(gained.len(), 1);
    }
}
