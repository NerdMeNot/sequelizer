//! Which lines one text keeps, drops and adds against another: enough to
//! show a proposed edit before it is applied.

/// One line of a diff, borrowed from the texts compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change<'a> {
    Same(&'a str),
    Removed(&'a str),
    Added(&'a str),
}

/// The largest table of line pairs compared exactly. Past it, the middle
/// that differs is shown as all removed, then all added: still correct,
/// only less tidy, and never quadratic in time or memory.
const MOST_PAIRS: usize = 250_000;

/// `old` turned into `new`, line by line: the common start and end kept
/// as they are, and the shortest set of removals and additions between.
#[must_use]
pub fn lines<'a>(old: &'a str, new: &'a str) -> Vec<Change<'a>> {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let end = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(old.len().min(new.len()) - start)
        .take_while(|(a, b)| a == b)
        .count();
    let head = part(&old, 0..start);
    let old_mid = part(&old, start..old.len() - end);
    let tail = part(&old, old.len() - end..old.len());
    let new_mid = part(&new, start..new.len() - end);
    head.iter()
        .copied()
        .map(Change::Same)
        .chain(middle(old_mid, new_mid))
        .chain(tail.iter().copied().map(Change::Same))
        .collect()
}

/// `lines[range]`, or nothing if the range is not in it.
fn part<'v, 'a>(lines: &'v [&'a str], range: std::ops::Range<usize>) -> &'v [&'a str] {
    lines.get(range).unwrap_or_default()
}

/// The differing middle, by the longest common subsequence of its lines.
fn middle<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<Change<'a>> {
    let (n, m) = (old.len(), new.len());
    if n.saturating_mul(m) > MOST_PAIRS {
        return old
            .iter()
            .copied()
            .map(Change::Removed)
            .chain(new.iter().copied().map(Change::Added))
            .collect();
    }
    // `longest(i, j)`: the longest common run of `old[i..]` and
    // `new[j..]`, in one flat table.
    let width = m + 1;
    let mut table = vec![0_u32; (n + 1) * width];
    let longest =
        |table: &[u32], i: usize, j: usize| table.get(i * width + j).copied().unwrap_or(0);
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            let value = if old.get(i) == new.get(j) {
                longest(&table, i + 1, j + 1) + 1
            } else {
                longest(&table, i + 1, j).max(longest(&table, i, j + 1))
            };
            if let Some(cell) = table.get_mut(i * width + j) {
                *cell = value;
            }
        }
    }
    let mut changes = Vec::with_capacity(n + m);
    let (mut i, mut j) = (0, 0);
    while let (Some(&a), Some(&b)) = (old.get(i), new.get(j)) {
        if a == b {
            changes.push(Change::Same(a));
            i += 1;
            j += 1;
        } else if longest(&table, i + 1, j) >= longest(&table, i, j + 1) {
            changes.push(Change::Removed(a));
            i += 1;
        } else {
            changes.push(Change::Added(b));
            j += 1;
        }
    }
    changes.extend(old.iter().skip(i).copied().map(Change::Removed));
    changes.extend(new.iter().skip(j).copied().map(Change::Added));
    changes
}

#[cfg(test)]
mod tests {
    use super::*;
    use Change::{Added, Removed, Same};

    #[test]
    fn an_added_condition_is_one_added_line() {
        let old = "SELECT *\nFROM orders o\nWHERE o.total > 10\nORDER BY 1";
        let new = "SELECT *\nFROM orders o\nWHERE o.total > 10\n  AND o.placed_at >= now() - interval '90 days'\nORDER BY 1";
        assert_eq!(
            lines(old, new),
            [
                Same("SELECT *"),
                Same("FROM orders o"),
                Same("WHERE o.total > 10"),
                Added("  AND o.placed_at >= now() - interval '90 days'"),
                Same("ORDER BY 1"),
            ]
        );
    }

    #[test]
    fn a_changed_line_is_removed_then_added() {
        assert_eq!(
            lines("a\nb\nc", "a\nB\nc"),
            [Same("a"), Removed("b"), Added("B"), Same("c")]
        );
    }

    #[test]
    fn empty_and_identical_texts() {
        assert_eq!(lines("", ""), []);
        assert_eq!(lines("", "x"), [Added("x")]);
        assert_eq!(lines("x", ""), [Removed("x")]);
        assert_eq!(lines("x\ny", "x\ny"), [Same("x"), Same("y")]);
    }

    #[test]
    fn repeated_lines_keep_their_order() {
        assert_eq!(
            lines("x\nx\ny", "x\ny\nx"),
            [Same("x"), Removed("x"), Same("y"), Added("x")]
        );
    }

    #[test]
    fn huge_differences_stay_linear() {
        let numbered = |prefix: &str| {
            (0..1_000)
                .map(|i| format!("{prefix}{i}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let (old, new) = (numbered("a"), numbered("b"));
        let changes = lines(&old, &new);
        assert_eq!(changes.len(), 2_000);
        assert_eq!(changes.first(), Some(&Removed("a0")));
        assert_eq!(changes.last(), Some(&Added("b999")));
    }
}
