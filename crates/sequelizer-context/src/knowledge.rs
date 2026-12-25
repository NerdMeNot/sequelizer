//! What people (and the AI, with their say) have written about a table:
//! one plain text per table, and one for the database. Here is what is
//! decided about such a text without IO: how two versions differ, a
//! change at a time, so each can be kept or undone; which columns the
//! table had when the text was written, so a later change to the table
//! marks the text out of date; and how much of it a question may take.

use crate::changes::altered;
use crate::{Change, Column, Name, Table};

/// The most of one text that goes with a question, in tokens (estimated
/// at 4 bytes each, as [`crate::Budget`] does).
pub const KNOWLEDGE_TOKENS: usize = 4_000;

/// [`KNOWLEDGE_TOKENS`] in bytes.
pub const KNOWLEDGE_BYTES: usize = KNOWLEDGE_TOKENS * 4;

/// A text's size in estimated tokens.
#[must_use]
pub const fn tokens(text: &str) -> usize {
    text.len().div_ceil(4)
}

/// The part of `text` a question may take: all of it, or as much as fits
/// in [`KNOWLEDGE_BYTES`], cut after a whole line where there is one. The
/// flag says whether anything was cut.
#[must_use]
pub fn within(text: &str) -> (&str, bool) {
    if text.len() <= KNOWLEDGE_BYTES {
        return (text, false);
    }
    let end = text.floor_char_boundary(KNOWLEDGE_BYTES);
    let head = text.get(..end).unwrap_or_default();
    let head = head
        .rfind('\n')
        .and_then(|at| head.get(..at))
        .unwrap_or(head);
    (head, true)
}

/// The table's columns as a text is written against them: one
/// `name<TAB>type` line each, kept beside the text.
#[must_use]
pub fn shape(table: &Table) -> String {
    table.columns.iter().fold(String::new(), |shape, column| {
        shape + &column.name + "\t" + &column.type_name + "\n"
    })
}

/// How `table` changed since a text was written against `shape`: columns
/// added, dropped or given another type. `None` while it is the same.
#[must_use]
pub fn since(shape: &str, table: &Table) -> Option<Change> {
    altered(&shaped(&table.name, shape), table)
}

/// The table `name` as it was when a text was written against `shape`.
#[must_use]
pub fn shaped(name: &Name, shape: &str) -> Table {
    let columns = shape
        .lines()
        .filter_map(|line| {
            let (name, type_name) = line.split_once('\t')?;
            Some(Column::new(name, type_name))
        })
        .collect();
    Table::new(name.clone(), columns)
}

/// Whether `word` appears in `line` as a whole word: not inside a longer
/// name (`reason` isn't in `reason_note`).
pub(crate) fn names(line: &str, word: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || c == '_';
    line.match_indices(word).any(|(at, _)| {
        let before = line.get(..at).and_then(|s| s.chars().next_back());
        let after = line.get(at + word.len()..).and_then(|s| s.chars().next());
        !before.is_some_and(part) && !after.is_some_and(part)
    })
}

/// The lines of `text` (counted from 0) that name one of `columns`: after
/// a change, the ones that speak of a column that is gone.
#[must_use]
pub fn naming(text: &str, columns: &[Box<str>]) -> Vec<usize> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| columns.iter().any(|column| names(line, column)))
        .map(|(at, _)| at)
        .collect()
}

/// The columns of `table` that `text` never names.
#[must_use]
pub fn unmentioned<'a>(text: &str, table: &'a Table) -> Vec<&'a str> {
    table
        .columns
        .iter()
        .map(|column| &*column.name)
        .filter(|name| !text.lines().any(|line| names(line, name)))
        .collect()
}

/// One line of a [`Diff`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line<'a> {
    /// In both versions.
    Same(&'a str),
    /// Only in the earlier version; part of change `n`.
    Removed(&'a str, usize),
    /// Only in the later version; part of change `n`.
    Added(&'a str, usize),
}

/// How a later version of a text differs from an earlier one, a line at
/// a time. Lines added or removed next to each other make one change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diff<'a> {
    pub lines: Vec<Line<'a>>,
    /// How many changes there are.
    pub changes: usize,
}

/// Past this many line pairs the diff is not worked out line by line:
/// the whole text reads as one change. The table it needs is 4 bytes a
/// pair, so this holds it to 4 MB; a text that fits [`KNOWLEDGE_BYTES`]
/// has a few hundred lines, far below it.
const MOST_PAIRS: usize = 1_000_000;

/// The diff from `before` to `after`.
#[must_use]
pub fn diff<'a>(before: &'a str, after: &'a str) -> Diff<'a> {
    let old: Vec<&str> = before.lines().collect();
    let new: Vec<&str> = after.lines().collect();
    let steps = if old.len().saturating_mul(new.len()) > MOST_PAIRS {
        old.iter()
            .map(|_| Step::Remove)
            .chain(new.iter().map(|_| Step::Add))
            .collect()
    } else {
        steps(&old, &new)
    };
    let (mut at_old, mut at_new) = (0, 0);
    let (mut changes, mut open) = (0, false);
    let mut lines = Vec::with_capacity(steps.len());
    for step in steps {
        let line = match step {
            Step::Keep => {
                open = false;
                at_old += 1;
                at_new += 1;
                Line::Same(new.get(at_new - 1).copied().unwrap_or_default())
            }
            Step::Remove | Step::Add => {
                if !open {
                    open = true;
                    changes += 1;
                }
                if step == Step::Remove {
                    at_old += 1;
                    Line::Removed(
                        old.get(at_old - 1).copied().unwrap_or_default(),
                        changes - 1,
                    )
                } else {
                    at_new += 1;
                    Line::Added(
                        new.get(at_new - 1).copied().unwrap_or_default(),
                        changes - 1,
                    )
                }
            }
        };
        lines.push(line);
    }
    Diff { lines, changes }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Keep,
    Remove,
    Add,
}

/// The shortest edit from `old` to `new`, by the longest common
/// subsequence of their lines. Within a change, removed lines come before
/// added ones.
fn steps(old: &[&str], new: &[&str]) -> Vec<Step> {
    let width = new.len() + 1;
    // common[i * width + j]: the longest common run of old[i..] and new[j..].
    let mut common = vec![0_u32; (old.len() + 1) * width];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            let value = if old.get(i) == new.get(j) {
                common.get((i + 1) * width + j + 1).copied().unwrap_or(0) + 1
            } else {
                let down = common.get((i + 1) * width + j).copied().unwrap_or(0);
                let right = common.get(i * width + j + 1).copied().unwrap_or(0);
                down.max(right)
            };
            if let Some(cell) = common.get_mut(i * width + j) {
                *cell = value;
            }
        }
    }
    let at = |i: usize, j: usize| common.get(i * width + j).copied().unwrap_or(0);
    let (mut i, mut j) = (0, 0);
    let mut steps = Vec::with_capacity(old.len() + new.len());
    while i < old.len() || j < new.len() {
        if i < old.len() && j < new.len() && old.get(i) == new.get(j) {
            steps.push(Step::Keep);
            i += 1;
            j += 1;
        } else if i < old.len() && (j == new.len() || at(i + 1, j) >= at(i, j + 1)) {
            steps.push(Step::Remove);
            i += 1;
        } else {
            steps.push(Step::Add);
            j += 1;
        }
    }
    steps
}

impl Diff<'_> {
    /// The text with the changes `kept` says yes to (by number) and the
    /// rest undone. Keeping all gives the later version; none, the
    /// earlier.
    #[must_use]
    pub fn apply(&self, kept: &[bool]) -> String {
        let keeps = |change: usize| kept.get(change).copied().unwrap_or(false);
        let mut text = self
            .lines
            .iter()
            .filter_map(|line| match *line {
                Line::Same(line) => Some(line),
                Line::Removed(line, change) => (!keeps(change)).then_some(line),
                Line::Added(line, change) => keeps(change).then_some(line),
            })
            .fold(String::new(), |text, line| text + line + "\n");
        text.pop();
        text
    }
}

/// What a draft of a table's facts is made from.
#[derive(Debug, Clone, Copy)]
pub struct DraftFrom<'a> {
    pub table: &'a Table,
    /// The text kept today: facts the draft keeps and adds to, or a note
    /// written before facts existed, which it turns into facts.
    pub current: Option<&'a str>,
    /// Sample rows as `result_text` writes them, when values may be sent;
    /// personal columns already withheld or redacted.
    pub samples: Option<&'a str>,
    /// Where the samples came from: "staging".
    pub environment: Option<&'a str>,
    /// What a person said to change ("refunds moved to billing.refunds
    /// in March"), when the draft is to work it in.
    pub note: Option<&'a str>,
    /// Say what every column holds, not only the unclear ones.
    pub every_column: bool,
    /// How the person's own queries read the table, a line each.
    pub queries: Option<&'a str>,
}

/// The shape a draft answers in, with every limit.
const SHAPE: &str = "row: \"What one row is\"\n\
per: [the columns that make a row unique, only where the primary key doesn't say it]\n\
deprecated: \"What to use instead\"   # only for a table no longer used\n\
leave_out:   # only rows that never count: tests, deleted rows, duplicates. Never a definition (what counts as late, or large)\n\
  - keep: \"an SQL condition true for the rows to keep: is_test = false\"\n\
    why: \"why the others are left out\"\n\
columns:\n\
  column_name:\n\
    means: \"what it holds, only where the name doesn't say it\"\n\
    unit: cents   # one of: cents, money, seconds, milliseconds, microseconds, days, bytes, grams, metres, percent, fraction, count\n\
    currency: EUR   # with cents or money\n\
    time: UTC   # the zone a time is stored in\n\
    reported: Europe/Berlin   # the zone the business reports in, if another\n\
    codes:\n\
      \"value\": \"what it means\"\n\
    personal: yes   # it holds something about a person\n\
    avoid: yes   # kept for history; nothing should read it\n\
watch:\n\
  - kind: history   # one of: duplicates, means-something, history, counting, slow, personal, other\n\
    columns: [the columns it is about]\n\
    line: \"one line\"\n\
joins:   # only joins no foreign key declares\n\
  - column: this table's column\n\
    to: schema.table.column\n";

/// The preamble that asks a model for a table's facts: the YAML shape and
/// its limits, the table from the catalog, the samples if any, today's
/// text, and what a person said to change. The model answers with the
/// YAML alone.
#[must_use]
pub fn draft_preamble(from: &DraftFrom<'_>) -> String {
    let table = from.table;
    let columns = table.columns.iter().fold(String::new(), |out, c| {
        let comment = c
            .comment
            .as_deref()
            .map_or_else(String::new, |c| format!(" -- {c}"));
        out + "- " + &c.name + " " + &c.type_name + &comment + "\n"
    });
    let references = table.references.iter().fold(String::new(), |out, r| {
        out + &format!(
            "- ({}) references {} ({})\n",
            r.columns.join(", "),
            r.target,
            r.target_columns.join(", ")
        )
    });
    let head = format!(
        "You record what a team knows about one database table, for people and for an AI \
         that writes SQL against it, as facts in YAML. Answer with the YAML alone, in this \
         shape, leaving out every field you have nothing for:\n\n{SHAPE}\n\
         Every text is one line of at most {} characters, in double quotes. Name only the \
         table's columns listed below. Say only what the facts below show; where you guess, \
         say \"probably\" in the line. List codes only from values you have seen. Never copy \
         a value that names or identifies a person.\n\n\
         Table {}{}\n",
        crate::facts::LINE_CHARS,
        table.name,
        table
            .row_estimate
            .map_or_else(String::new, |rows| format!(", about {rows} rows")),
    );
    let comment = table
        .comment
        .as_ref()
        .map_or_else(String::new, |c| format!("Its comment: {c}\n"));
    let references = if references.is_empty() {
        references
    } else {
        format!("References:\n{references}")
    };
    let samples = from.samples.map_or_else(String::new, |samples| {
        format!(
            "\nSample rows from {} (personal columns withheld or redacted):\n{samples}\n",
            from.environment.unwrap_or("the database")
        )
    });
    let current = from
        .current
        .filter(|c| !c.trim().is_empty())
        .map_or_else(String::new, |current| {
            if crate::facts::is_facts(current) {
                format!(
                    "\nThe facts kept today. Keep them and their wording unless they are wrong, and add to them:\n{current}\n"
                )
            } else {
                format!("\nA note written before facts were kept. Turn what it says into facts:\n{current}\n")
            }
        });
    let note = from.note.map_or_else(String::new, |note| {
        format!(
            "\nA person says: \"{}\"\nChange the facts as it says, and keep the rest exactly as they are.\n",
            note.trim()
        )
    });
    let every = if from.every_column {
        "\nSay what every column holds, even where the name is plain, in a few words for someone \
         new here. Give `unit` to every number that measures something, and `codes` to every \
         column whose sample values are a short list of codes.\n"
    } else {
        ""
    };
    let queries = from.queries.map_or_else(String::new, |queries| {
        format!("\nHow people here read it:\n{queries}\n")
    });
    format!(
        "{head}{comment}Columns:\n{columns}{references}{samples}{queries}{every}{current}{note}"
    )
}

/// A model's answer without the code fence some models wrap it in.
#[must_use]
pub fn unfenced(answer: &str) -> &str {
    let trimmed = answer.trim();
    trimmed
        .strip_prefix("```markdown")
        .or_else(|| trimmed.strip_prefix("```yaml"))
        .or_else(|| trimmed.strip_prefix("```yml"))
        .or_else(|| trimmed.strip_prefix("```md"))
        .or_else(|| trimmed.strip_prefix("```"))
        .and_then(|inner| inner.strip_suffix("```"))
        .map_or(trimmed, str::trim)
}

/// `text` with `line` added as a bullet at the end of the section under
/// `heading` (`## Watch out for`), which is added at the end if the text
/// has none.
#[must_use]
pub fn with_line(text: &str, heading: &str, line: &str) -> String {
    let bullet = format!("- {}", line.trim());
    let lines: Vec<&str> = text.trim_end().lines().collect();
    let Some(start) = lines.iter().position(|l| l.trim() == heading) else {
        let before = text.trim_end();
        return if before.is_empty() {
            format!("{heading}\n{bullet}\n")
        } else {
            format!("{before}\n\n{heading}\n{bullet}\n")
        };
    };
    // The section ends at the next heading; the line goes after its last
    // non-blank line.
    let end = lines
        .iter()
        .skip(start + 1)
        .position(|l| l.starts_with('#'))
        .map_or(lines.len(), |at| start + 1 + at);
    let last = (start..end)
        .rev()
        .find(|&at| lines.get(at).is_some_and(|l| !l.trim().is_empty()))
        .unwrap_or(start);
    let (head, tail) = lines.split_at((last + 1).min(lines.len()));
    let mut out: Vec<&str> = head.to_vec();
    out.push(&bullet);
    out.extend_from_slice(tail);
    out.join("\n") + "\n"
}

/// How a text that went with a question stands on this server: columns
/// it names that aren't here yet (it is ahead, written against an
/// environment further on), and columns here it predates (out of date).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Standing {
    pub not_here_yet: Vec<Box<str>>,
    pub since: Vec<Box<str>>,
}

/// [`Standing`] from the change [`since`] found.
#[must_use]
pub fn standing(change: &Change) -> Standing {
    match change {
        Change::Altered {
            added,
            dropped,
            retyped,
            ..
        } => Standing {
            not_here_yet: dropped.clone(),
            since: added
                .iter()
                .cloned()
                .chain(retyped.iter().map(|(c, ..)| c.clone()))
                .collect(),
        },
        Change::Added(_) | Change::Dropped(_) => Standing::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Name;

    fn refunds(columns: &[(&str, &str)]) -> Table {
        Table::new(
            Name::new("billing", "refunds"),
            columns.iter().map(|(n, t)| Column::new(n, t)).collect(),
        )
    }

    #[test]
    fn a_renamed_column_reads_as_dropped_and_added_since_the_text() {
        let then = refunds(&[("id", "bigint"), ("reason", "text")]);
        let now = refunds(&[
            ("id", "bigint"),
            ("reason_note", "text"),
            ("reason_code", "text"),
        ]);
        assert_eq!(since(&shape(&then), &then), None);
        let Some(Change::Altered { added, dropped, .. }) = since(&shape(&then), &now) else {
            panic!("the table changed");
        };
        assert_eq!(&*dropped, [Box::from("reason")]);
        assert_eq!(
            &*added,
            [Box::from("reason_note"), Box::from("reason_code")]
        );
    }

    #[test]
    fn a_retyped_column_is_a_change_too() {
        let then = refunds(&[("amount", "integer")]);
        let now = refunds(&[("amount", "bigint")]);
        assert!(
            matches!(since(&shape(&then), &now), Some(Change::Altered { retyped, .. }) if retyped.len() == 1)
        );
    }

    #[test]
    fn only_lines_naming_a_gone_column_as_a_word_are_found() {
        let text = "## Columns\n- reason: what the agent typed\n- reason_note: later\n- amount (not the reason)";
        assert_eq!(naming(text, &[Box::from("reason")]), [1, 3]);
    }

    #[test]
    fn columns_the_text_never_names_are_listed() {
        let table = refunds(&[
            ("id", "bigint"),
            ("amount_cents", "bigint"),
            ("meta", "jsonb"),
        ]);
        assert_eq!(
            unmentioned("- amount_cents: in cents\n- id is the key", &table),
            ["meta"]
        );
    }

    #[test]
    fn a_long_text_is_cut_after_a_whole_line() {
        let line = "x".repeat(99);
        let text = vec![line.as_str(); 200].join("\n");
        let (head, cut) = within(&text);
        assert!(cut);
        assert!(head.len() <= KNOWLEDGE_BYTES);
        assert!(head.ends_with('x'));
        assert_eq!(head.len() % 100, 99);
        assert_eq!(within("short"), ("short", false));
    }

    #[test]
    fn a_long_line_without_breaks_is_cut_at_a_character() {
        let text = "é".repeat(KNOWLEDGE_BYTES);
        let (head, cut) = within(&text);
        assert!(cut);
        assert!(head.len() <= KNOWLEDGE_BYTES && !head.is_empty());
    }

    #[test]
    fn changes_are_numbered_and_kept_one_at_a_time() {
        let before = "a\nold revenue\nc\nd";
        let after = "a\nnew revenue\nc\nd\nadded line";
        let diff = diff(before, after);
        assert_eq!(diff.changes, 2);
        assert_eq!(
            diff.lines,
            [
                Line::Same("a"),
                Line::Removed("old revenue", 0),
                Line::Added("new revenue", 0),
                Line::Same("c"),
                Line::Same("d"),
                Line::Added("added line", 1),
            ]
        );
        assert_eq!(diff.apply(&[true, true]), after);
        assert_eq!(diff.apply(&[false, false]), before);
        assert_eq!(
            diff.apply(&[false, true]),
            "a\nold revenue\nc\nd\nadded line"
        );
        assert_eq!(diff.apply(&[true]), "a\nnew revenue\nc\nd");
    }

    #[test]
    fn a_first_draft_is_one_change_and_the_same_text_none() {
        let draft = diff("", "## What it is\nOne row per parcel.");
        assert_eq!(draft.changes, 1);
        assert_eq!(draft.apply(&[true]), "## What it is\nOne row per parcel.");
        assert_eq!(draft.apply(&[]), "");
        assert_eq!(diff("a\nb", "a\nb").changes, 0);
    }

    #[test]
    fn texts_past_the_pair_limit_read_as_one_change() {
        let old = vec!["o"; 1_100].join("\n");
        let new = vec!["n"; 1_100].join("\n");
        let diff = diff(&old, &new);
        assert_eq!(diff.changes, 1);
        assert_eq!(diff.apply(&[true]), new);
    }

    #[test]
    fn a_draft_is_asked_with_the_tables_facts_samples_and_todays_text() {
        let table = Table::new(
            Name::new("public", "orders"),
            vec![
                Column::new("id", "bigint"),
                Column::new("total", "integer").with_comment("cents"),
            ],
        )
        .with_rows(400_000);
        let from = DraftFrom {
            table: &table,
            current: Some("## What it is\nOne row per order."),
            samples: Some("id | total\n1 | 1250"),
            environment: Some("staging"),
            note: Some("total excludes VAT"),
            every_column: true,
            queries: Some("- joined to public.customers on customer_id, 9 times"),
        };
        let preamble = draft_preamble(&from);
        assert!(preamble.contains("Answer with the YAML alone"));
        assert!(preamble.contains("at most 140 characters"));
        assert!(
            preamble.contains("Turn what it says into facts"),
            "today's text is prose"
        );
        assert!(preamble.contains("A person says: \"total excludes VAT\""));
        assert!(preamble.contains("Table public.orders, about 400000 rows"));
        assert!(preamble.contains("- total integer -- cents"));
        assert!(preamble.contains("Sample rows from staging"));
        assert!(preamble.contains("Say what every column holds"));
        assert!(preamble.contains("How people here read it:\n- joined to public.customers"));
        assert!(preamble.contains("One row per order."));
        let facts = draft_preamble(&DraftFrom {
            current: Some("# sequelizer facts 1\nrow: \"One order.\""),
            ..from
        });
        assert!(facts.contains("The facts kept today"));
        let bare = draft_preamble(&DraftFrom {
            samples: None,
            current: None,
            note: None,
            ..from
        });
        assert!(
            !bare.contains("Sample rows")
                && !bare.contains("kept today")
                && !bare.contains("A person says")
        );
    }

    #[test]
    fn a_fenced_answer_is_unwrapped() {
        assert_eq!(
            unfenced("```markdown\n## What it is\nx\n```"),
            "## What it is\nx"
        );
        assert_eq!(unfenced("  ## Columns\n"), "## Columns");
        assert_eq!(unfenced("```yaml\nrow: x\n```"), "row: x");
    }

    #[test]
    fn a_kept_correction_goes_under_its_heading_or_starts_one() {
        let text =
            "## What it is\nOrders.\n\n## Watch out for\n- Test rows.\n\n## How we count\nBy day.";
        assert_eq!(
            with_line(text, "## Watch out for", "Refunds live in billing.refunds."),
            "## What it is\nOrders.\n\n## Watch out for\n- Test rows.\n- Refunds live in billing.refunds.\n\n## How we count\nBy day.\n"
        );
        assert_eq!(
            with_line("## What it is\nOrders.", "## Watch out for", "x"),
            "## What it is\nOrders.\n\n## Watch out for\n- x\n"
        );
        assert_eq!(
            with_line("", "## Watch out for", "x"),
            "## Watch out for\n- x\n"
        );
    }

    #[test]
    fn a_text_ahead_of_this_server_names_columns_not_here_yet() {
        let here = Table::new(
            Name::new("public", "orders"),
            vec![Column::new("id", "bigint"), Column::new("note", "text")],
        );
        let change = since("id\tbigint\nrefund_cents\tinteger\n", &here).unwrap();
        let standing = standing(&change);
        assert_eq!(standing.not_here_yet, ["refund_cents".into()]);
        assert_eq!(standing.since, ["note".into()]);
    }
}
