//! What stands behind an answer: a statement read into what it shows and
//! what it reads from, and the statements that look closer at one of its
//! rows. The rows a figure was made of, a month by its days, a total by
//! something else. Worked out from the SQL, so it is the same for one
//! built by picking, typed, or written by a model.
//!
//! Only what is understood whole is taken: anything that would make the
//! new figures differ from the ones pressed (`UNION`, `DISTINCT`, windows,
//! grouping by something not shown) is left alone, never guessed at.

use std::ops::Range;

use sequelizer_context::Column;
use sequelizer_context::ask::period::Day;
use sequelizer_engine::question::Step;

use crate::Dialect;
use crate::blanks::{Reads, next_clause, numbered, with_blanks};
use crate::complete::quote_name_in;
use crate::dialect::rules;
use crate::lex::TokenKind;
use crate::scope::Sig;
use crate::word::is_aggregate;

/// What can stand after a statement's conditions.
const AFTER: [&str; 8] = [
    "group", "having", "window", "order", "limit", "offset", "fetch", "for",
];
/// The second words of types written in two: never a column's new name.
const TYPE_ENDS: [&str; 3] = ["precision", "varying", "zone"];

/// A column the statement shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown<'a> {
    /// As it is worked out, without its name.
    pub sql: &'a str,
    /// What the answer calls it, where the statement says.
    pub name: Option<Box<str>>,
    /// Worked out over many rows; what isn't tells the rows apart.
    pub figure: bool,
}

/// What a column of an answer holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Made {
    /// Values as a table has them.
    Kept,
    /// Worked out over many rows, and not to be added up: an average, a
    /// share, or a count of the different ones, which may count one of them
    /// on every row.
    Figure,
    /// A sum or a count, which adds up over the answer's rows.
    Sum,
}

/// A value one of the answer's columns has: the column's place, and its
/// text as the server wrote it (`None` for NULL).
pub type Held<'v> = (usize, Option<&'v str>);

/// A statement, read into its parts.
#[derive(Debug, Clone)]
pub struct Behind<'a> {
    dialect: Dialect,
    /// Its `WITH`, before the first word of the query itself.
    opening: &'a str,
    pub shown: Vec<Shown<'a>>,
    from: &'a str,
    /// Its conditions, safe to be joined to others by AND.
    kept: Option<String>,
    /// Its rows are figures over many, not rows of a table.
    pub sums_up: bool,
}

/// Whether `sigs` works out sums and counts alone, scaled by a number at
/// the most.
fn is_sum(sigs: &[Sig<'_>]) -> bool {
    const WRAPS: [&str; 4] = ["round", "coalesce", "sum", "count"];
    let mut some = false;
    let mut deep = 0_usize;
    let named = |sig: &Sig<'_>, names: &[&str]| {
        let mut names = names.iter();
        names.any(|name| sig.name.eq_ignore_ascii_case(name))
    };
    for (at, sig) in sigs.iter().enumerate() {
        let called = sigs.get(at + 1).is_some_and(|next| next.is("("));
        let before = at.checked_sub(1).and_then(|before| sigs.get(before));
        let of_sum = before.is_some_and(|before| named(before, &["sum", "count"]));
        if sig.is("(") && (deep > 0 || of_sum) {
            deep += 1;
        } else if sig.is(")") {
            deep = deep.saturating_sub(1);
        }
        if deep > 0 {
            some = true;
            // Within a sum anything goes, but for telling its rows apart.
            if sig.is_kw("distinct") {
                return false;
            }
            continue;
        }
        let by = sigs.get(at + 1);
        let scaled = by.is_some_and(|by| by.kind == TokenKind::Number);
        let wraps = called && named(sig, &WRAPS);
        let part = ["(", ")", "+", "-", "::", ",", "."];
        let fine = wraps
            || part.iter().any(|part| sig.is(part))
            || ((sig.is("*") || sig.is("/")) && scaled)
            || sig.kind == TokenKind::Number
            || before.is_some_and(|before| before.is("::"));
        if !fine {
            return false;
        }
    }
    some
}

/// A time cut to the start of its month, week or day.
struct Cut<'a> {
    step: Step,
    of: &'a str,
    /// What it is cast to after: `::date`.
    cast: &'a str,
    /// It is a date made of its parts, already its stretch's first day.
    made: bool,
}

impl<'a> Behind<'a> {
    /// `sql` in its parts; `None` for one that can't be looked behind.
    #[must_use]
    pub fn of(dialect: Dialect, sql: &'a str) -> Option<Self> {
        let mut sigs = with_blanks(dialect, sql);
        while sigs.last().is_some_and(|sig| sig.is(";")) {
            sigs.pop();
        }
        let joins_results = next_clause(&sigs, 0, &["union", "intersect", "except"]).is_some();
        if joins_results || sigs.iter().any(|sig| sig.is(";")) {
            return None;
        }
        let select = next_clause(&sigs, 0, &["select"])?;
        let from = next_clause(&sigs, select, &["from"])?;
        let items = sigs.get(select + 1..from)?;
        if items.iter().any(|sig| sig.is_kw("over"))
            || items.first().is_some_and(|sig| sig.is_kw("distinct"))
        {
            return None;
        }
        let ends = next_clause(&sigs, from, &AFTER).unwrap_or(sigs.len());
        let clause = next_clause(&sigs, from, &["where"]).filter(|at| *at < ends);
        let text = |range: Range<usize>| {
            let (first, last) = (sigs.get(range.start)?, sigs.get(range.end.checked_sub(1)?)?);
            sql.get(first.range.start..last.range.end)
        };
        let kept = match clause {
            Some(at) => {
                let held = text(at + 1..ends)?;
                // An OR would let rows past what is held beside it.
                let either = next_clause(sigs.get(..ends)?, at, &["or"]).is_some();
                Some(if either {
                    format!("({held})")
                } else {
                    held.to_owned()
                })
            }
            None => None,
        };
        let shown: Vec<(Range<usize>, Shown<'a>)> = parted(&sigs, select + 1..from)
            .into_iter()
            .map(|range| {
                let (range, name) = named(&sigs, range);
                let shown = Shown {
                    sql: text(range.clone())?,
                    name,
                    figure: false,
                };
                Some((range, shown))
            })
            .collect::<Option<_>>()?;
        let by = grouped_by(&sigs, from, &shown)?;
        let figures = by.is_some()
            || shown
                .iter()
                .any(|(range, _)| range.clone().any(|at| is_aggregate(&sigs, at)));
        let by = by.unwrap_or_default();
        let shown: Vec<Shown<'a>> = shown
            .into_iter()
            .enumerate()
            .map(|(at, (_, shown))| Shown {
                figure: figures && !by.contains(&at),
                ..shown
            })
            .collect();
        if figures && shown.iter().any(Shown::is_all) {
            return None;
        }
        Some(Self {
            dialect,
            opening: sql.get(..sigs.get(select)?.range.start)?,
            shown,
            from: text(from + 1..clause.unwrap_or(ends))?,
            kept,
            sums_up: figures,
        })
    }

    /// What each column's values are, by how they are worked out.
    #[must_use]
    pub fn made(&self) -> Vec<Made> {
        let shown = self.shown.iter();
        shown
            .map(|shown| match shown.figure {
                false => Made::Kept,
                true if is_sum(&with_blanks(self.dialect, shown.sql)) => Made::Sum,
                true => Made::Figure,
            })
            .collect()
    }

    /// The rows themselves, those with these values: what a figure was
    /// made of.
    #[must_use]
    pub fn rows(&self, held: &[Held<'_>]) -> Option<String> {
        Some(self.written("*", &self.holding(held)?))
    }

    /// The same figures by a finer or a wider stretch of time than the
    /// column at `at` has now, over the rows with these values. Another
    /// column held at one value has nothing left to tell apart.
    #[must_use]
    pub fn stepped(&self, at: usize, step: Step, held: &[Held<'_>]) -> Option<String> {
        let cut = self.cut(at)?;
        // Made of its year and month, there are no days in it to find.
        if cut.made && step < cut.step {
            return None;
        }
        let day_alone = cut.cast.eq_ignore_ascii_case("::date");
        // A date has no hours to show.
        let cast = if step == Step::Hour && day_alone {
            ""
        } else {
            cut.cast
        };
        let start = (rules(self.dialect).writes.start_of)(step, cut.of);
        let by: Vec<(String, String)> = self
            .shown
            .iter()
            .enumerate()
            .filter(|(nth, shown)| {
                let held = held.iter().any(|(held, _)| held == nth);
                !shown.figure && (*nth == at || !held)
            })
            .map(|(nth, shown)| {
                Some(if nth == at {
                    // "month" would say the wrong thing over days.
                    (format!("{start}{cast}"), step.word().to_owned())
                } else {
                    (shown.sql.to_owned(), shown.called()?)
                })
            })
            .collect::<Option<_>>()?;
        self.regrouped(&by, true, held)
    }

    /// The same figures told apart by `column` (as the statement can write
    /// it) alone, over the rows with these values: by the stretch of time
    /// `step` where it is one.
    #[must_use]
    pub fn broken_by(
        &self,
        column: &str,
        name: &str,
        step: Option<Step>,
        held: &[Held<'_>],
    ) -> Option<String> {
        let by = match step {
            Some(step) => (
                (rules(self.dialect).writes.start_of)(step, column),
                step.word().to_owned(),
            ),
            None => (column.to_owned(), name.to_owned()),
        };
        self.regrouped(&[by], step.is_some(), held)
    }

    /// How many rows there are of each value of a column of a listing, the
    /// most first; of each stretch of time where `step` cuts it to one.
    #[must_use]
    pub fn counted_by(&self, at: usize, name: &str, step: Option<Step>) -> Option<String> {
        let column = self.listed(at, name)?;
        let (by, name, order) = match step {
            Some(step) => (
                (rules(self.dialect).writes.start_of)(step, &column),
                step.word(),
                "1",
            ),
            None => (column, name, "2 DESC"),
        };
        let name = quote_name_in(self.dialect, name);
        let shown = if by == *name {
            by
        } else {
            format!("{by} AS {name}")
        };
        // A word of the language in some.
        let rows = quote_name_in(self.dialect, "rows");
        let sql = self.written(&format!("{shown},\n       count(*) AS {rows}"), &[]);
        Some(format!("{sql}\nGROUP BY 1\nORDER BY {order}"))
    }

    /// The total, the average, the smallest and the largest of a listing's
    /// column of numbers.
    #[must_use]
    pub fn summed(&self, at: usize, name: &str) -> Option<String> {
        let column = self.listed(at, name)?;
        let shown = [
            ("sum", "total"),
            ("avg", "average"),
            ("min", "smallest"),
            ("max", "largest"),
        ]
        .map(|(sum, name)| format!("{sum}({column}) AS {name}"));
        Some(self.written(&shown.join(",\n       "), &[]))
    }

    /// A listing's column as another statement over the same rows says it.
    fn listed(&self, at: usize, name: &str) -> Option<String> {
        if self.sums_up {
            return None;
        }
        Some(if self.shown.iter().any(Shown::is_all) {
            quote_name_in(self.dialect, name).into_owned()
        } else {
            self.shown.get(at)?.sql.to_owned()
        })
    }

    /// The stretch of time the column at `at` is cut to, if it is one.
    #[must_use]
    pub fn step(&self, at: usize) -> Option<Step> {
        self.cut(at).map(|cut| cut.step)
    }

    /// The table column the answer's column at `at`, called `name` there,
    /// shows as it is; one cut to its month is that time's.
    #[must_use]
    pub fn column<'c, 'r>(
        &self,
        at: usize,
        name: &str,
        reads: &'r [Reads<'c>],
    ) -> Option<(&'r Reads<'c>, &'c Column)> {
        if self.shown.iter().any(Shown::is_all) {
            // `*` moves every place after it: only the name says.
            return only(reads, name);
        }
        let shown = self.shown.get(at)?;
        let sql = self.cut(at).map_or(shown.sql, |cut| cut.of);
        let sigs = with_blanks(self.dialect, sql);
        let dotted = sigs.iter().skip(1).step_by(2).all(|sig| sig.is("."));
        let names: Vec<&str> = sigs
            .iter()
            .step_by(2)
            .map(|sig| sig.is_name().then_some(&*sig.name))
            .collect::<Option<_>>()?;
        match names[..] {
            [column] if dotted => only(reads, column),
            [.., handle, column] if dotted => {
                let read = reads.iter().find(|read| *read.handle == *handle)?;
                Some((read, column_of(read, column)?))
            }
            _ => None,
        }
    }

    /// The condition that keeps this value of the column at `at`.
    fn holds(&self, (at, value): Held<'_>) -> Option<String> {
        let shown = self.shown.get(at).filter(|shown| !shown.figure)?;
        let sql = tight(self.dialect, shown.sql);
        Some(match value {
            Some(value) => {
                let literal = (rules(self.dialect).writes.text)(value);
                format!("{sql} = {literal}")
            }
            None => format!("{sql} IS NULL"),
        })
    }

    fn holding(&self, held: &[Held<'_>]) -> Option<Vec<String>> {
        held.iter().map(|held| self.holds(*held)).collect()
    }

    fn written(&self, shown: &str, held: &[String]) -> String {
        let kept: Vec<&str> = self.kept.iter().chain(held).map(String::as_str).collect();
        let conditions = if kept.is_empty() {
            String::new()
        } else {
            format!("\nWHERE {}", kept.join("\n  AND "))
        };
        format!(
            "{}SELECT {shown}\nFROM {}{conditions}",
            self.opening, self.from
        )
    }

    /// The statement's figures by `by`, each with its name: in time's
    /// order, or the most first.
    fn regrouped(
        &self,
        by: &[(String, String)],
        in_time: bool,
        held: &[Held<'_>],
    ) -> Option<String> {
        if !self.sums_up {
            return None;
        }
        let figures: Vec<(String, String)> = self
            .shown
            .iter()
            .filter(|shown| shown.figure)
            .map(|shown| Some((shown.sql.to_owned(), shown.called()?)))
            .collect::<Option<_>>()?;
        figures.first()?;
        let mut names: Vec<String> = Vec::new();
        let shown: Vec<String> = by
            .iter()
            .chain(&figures)
            .map(|(sql, name)| {
                let free = numbered(name, |tried| names.iter().any(|known| known == tried));
                let name = quote_name_in(self.dialect, &free).into_owned();
                names.push(free);
                if *sql == name || sql.ends_with(&format!(".{name}")) {
                    sql.clone() // the list is borrowed
                } else {
                    format!("{sql} AS {name}")
                }
            })
            .collect();
        let places: Vec<String> = (1..=by.len()).map(|n| n.to_string()).collect();
        let places = places.join(", ");
        let order = if in_time {
            places.clone() // the grouping's own
        } else {
            format!("{} DESC", by.len() + 1)
        };
        let sql = self.written(&shown.join(",\n       "), &self.holding(held)?);
        Some(format!("{sql}\nGROUP BY {places}\nORDER BY {order}"))
    }

    /// Its first figure or the one at `at`, and its rows, over what
    /// `held` and `within` keep: what [`why`](crate::why) counts by.
    pub(crate) fn over(
        &self,
        held: &[Held<'_>],
        within: Option<(usize, Day, Day)>,
    ) -> Option<(&str, String)> {
        let mut kept = self.holding(held)?;
        if let Some((at, from, until)) = within {
            let of = tight(self.dialect, self.cut(at)?.of);
            let writes = &rules(self.dialect).writes;
            let day = |day: Day| (writes.day)(&(writes.text)(&day.iso()));
            // Ends rather than the cut itself: an index can find them.
            kept.push(format!("{of} >= {}", day(from)));
            kept.push(format!("{of} < {}", day(until)));
        }
        let kept: Vec<&str> = self.kept.iter().chain(&kept).map(String::as_str).collect();
        let kept = if kept.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", kept.join(" AND "))
        };
        Some((self.opening, format!("FROM {}{kept}", self.from)))
    }

    /// What `sql` averages, where it is one average, rounded or not.
    pub(crate) fn averaged(&self, sql: &'a str) -> Option<&'a str> {
        let sigs = with_blanks(self.dialect, sql);
        let at = match sigs.first()? {
            first if first.name.eq_ignore_ascii_case("round") => 2,
            _ => 0,
        };
        let opens = sigs.get(at + 1).filter(|sig| sig.is("("))?;
        if !sigs.get(at)?.name.eq_ignore_ascii_case("avg") {
            return None;
        }
        let rest = sql.get(opens.range.end..)?;
        let ends = closing(rest)?;
        // `avg(a) / avg(b)` is no average.
        let after = rest.get(ends + 1..)?.trim();
        let alone = after.is_empty() || (at == 2 && after.starts_with([',', ')', ':']));
        let inner = rest.get(..ends)?;
        let distinct = inner
            .trim_start()
            .get(..8)
            .is_some_and(|w| w.eq_ignore_ascii_case("distinct"));
        (alone && !distinct).then_some(inner)
    }

    fn cut(&self, at: usize) -> Option<Cut<'a>> {
        let sql = self.shown.get(at).filter(|shown| !shown.figure)?.sql;
        made_date(sql).or_else(|| self.started(sql))
    }

    /// `sql`, a time cut in a way the dialect writes it.
    fn started(&self, sql: &'a str) -> Option<Cut<'a>> {
        let writes = &rules(self.dialect).writes;
        let ours = Step::ALL.into_iter().find_map(|step| {
            let written = (writes.start_of)(step, "\0");
            let (before, after) = written.split_once('\0')?;
            cut_as(sql, step, before, |of| after.replace('\0', of))
        });
        ours.or_else(|| {
            writes.also_starts.iter().find_map(|(step, written)| {
                let (before, after) = written.split_once("{}")?;
                cut_as(sql, *step, before, |of| after.replace("{}", of))
            })
        })
    }
}

/// `sql` as a call that starts with `before`, then the time it cuts, then
/// what `after` says of that time, and at most a cast.
fn cut_as<'a>(
    sql: &'a str,
    step: Step,
    before: &str,
    after: impl FnOnce(&str) -> String,
) -> Option<Cut<'a>> {
    let before = before.trim_end();
    let opens = sql.get(..before.len())?;
    if !opens.eq_ignore_ascii_case(before) {
        return None;
    }
    let rest = sql.get(before.len()..)?;
    let closes = closing(rest)? + 1;
    // Up to a comma of its own: what follows says how it is cut.
    let of = rest.get(..first_part(rest).unwrap_or(closes - 1))?.trim();
    let after = after(of);
    // What the call says, and what is put after it.
    let (inside, put) = after.split_at_checked(closing(&after)? + 1)?;
    let said = rest.get(..closes)?.trim_start().strip_prefix(of)?;
    if !same_but_spaces(said, inside) {
        return None;
    }
    let more = rest.get(closes..)?;
    let cast = more.get(more.find("::").unwrap_or(more.len())..)?;
    let plain = cast.strip_prefix("::").is_some_and(|name| {
        name.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ' ')
    });
    let is_whole = same_but_spaces(more.strip_suffix(cast)?, put);
    (is_whole && (cast.is_empty() || plain)).then_some(Cut {
        step,
        of,
        cast,
        made: false,
    })
}

/// Where the first argument of `rest`, a call's insides, ends, if another
/// follows it.
fn first_part(rest: &str) -> Option<usize> {
    let mut deep = 0_u32;
    let mut quoted = None;
    for (at, c) in rest.char_indices() {
        match (quoted, c) {
            (Some(quote), c) if c == quote => quoted = None,
            (None, '\'' | '"') => quoted = Some(c),
            (None, '(') => deep += 1,
            (None, ')') => deep = deep.checked_sub(1)?,
            (None, ',') if deep == 0 => return Some(at),
            _ => {}
        }
    }
    None
}

fn same_but_spaces(a: &str, b: &str) -> bool {
    let plain = |text: &str| -> String {
        let kept = text.chars().filter(|c| !c.is_whitespace());
        kept.map(|c| c.to_ascii_lowercase()).collect()
    };
    plain(a) == plain(b)
}

/// `make_date(year, month, 1)`, how a table that keeps a time in parts has
/// it by month; by day with a day of its own, by year with neither.
fn made_date(sql: &str) -> Option<Cut<'_>> {
    const MADE: &str = "make_date(";
    let opens = sql.get(..MADE.len())?;
    let rest = sql.get(MADE.len()..)?;
    if !opens.eq_ignore_ascii_case(MADE) || closing(rest)? + 1 != rest.len() {
        return None;
    }
    let parts: Vec<&str> = rest.strip_suffix(')')?.split(',').map(str::trim).collect();
    let [_, month, day] = *parts else {
        return None; // or a part with a comma of its own
    };
    let step = match (month, day) {
        ("1", "1") => Step::Year,
        (_, "1") => Step::Month,
        _ => Step::Day,
    };
    Some(Cut {
        step,
        of: sql,
        cast: "",
        made: true,
    })
}

impl Shown<'_> {
    /// `*`, or a table's.
    fn is_all(&self) -> bool {
        self.sql == "*" || self.sql.ends_with(".*")
    }

    /// Its name in the answer, or the first word it starts with.
    fn called(&self) -> Option<String> {
        self.name.as_ref().map(ToString::to_string).or_else(|| {
            let word: String = self
                .sql
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            (!word.is_empty()).then_some(word)
        })
    }
}

/// `sql` in another order: by the answer's column at `at` (from 0), the
/// largest first when `down`, empty ones always last. One that keeps only
/// some of its rows (`LIMIT`) keeps the same ones.
#[must_use]
pub fn sorted(dialect: Dialect, sql: &str, at: usize, down: bool) -> String {
    let sigs = with_blanks(dialect, sql);
    let place = at + 1;
    let order = if down && !rules(dialect).writes.nulls_last {
        format!("ORDER BY {place} DESC")
    } else if down {
        format!("ORDER BY {place} DESC NULLS LAST")
    } else {
        format!("ORDER BY {place}")
    };
    let end = sigs
        .iter()
        .rev()
        .find(|sig| !sig.is(";"))
        .map_or(sql.len(), |sig| sig.range.end);
    let whole = sql.get(..end).unwrap_or(sql);
    let picks_some = [
        "union",
        "intersect",
        "except",
        "limit",
        "offset",
        "fetch",
        "for",
    ];
    if next_clause(&sigs, 0, &picks_some).is_some() {
        return format!("SELECT *\nFROM (\n{whole}\n) AS answer\n{order}");
    }
    let from = next_clause(&sigs, 0, &["select"]).unwrap_or(0);
    let clause = next_clause(&sigs, from, &["order"]).and_then(|at| sigs.get(at));
    let kept = clause
        .and_then(|sig| sql.get(..sig.range.start))
        .unwrap_or(whole);
    format!("{}\n{order}", kept.trim_end())
}

/// The tokens of `range` between its own commas.
pub(crate) fn parted(sigs: &[Sig<'_>], range: Range<usize>) -> Vec<Range<usize>> {
    let mut depth = 0_usize;
    let mut parts = Vec::new();
    let mut start = range.start;
    for at in range.clone() {
        let Some(sig) = sigs.get(at) else { break };
        if sig.is("(") || sig.is("[") {
            depth += 1;
        } else if sig.is(")") || sig.is("]") {
            depth = depth.saturating_sub(1);
        } else if depth == 0 && sig.is(",") {
            parts.push(start..at);
            start = at + 1;
        }
    }
    parts.push(start..range.end);
    parts
}

/// A shown column's tokens without its name, and the name.
pub(crate) fn named(sigs: &[Sig<'_>], range: Range<usize>) -> (Range<usize>, Option<Box<str>>) {
    let sig = |back: usize| {
        let at = range
            .end
            .checked_sub(back)
            .filter(|at| *at >= range.start)?;
        sigs.get(at)
    };
    let Some(last) = sig(1) else {
        return (range, None);
    };
    let name = || Some(Box::from(&*last.name));
    if sig(2).is_some_and(|sig| sig.is_kw("as")) {
        return (range.start..range.end - 2, name());
    }
    if !last.is_name() {
        // `count(*)` is called `count`, which its own words say.
        return (range, None);
    }
    let of_a_type =
        TYPE_ENDS.contains(&&*last.name) || sig(2).is_some_and(|before| before.is("::"));
    if of_a_type && range.len() > 1 {
        return (range, None);
    }
    let bare = sig(2).is_some_and(|before| before.kind != TokenKind::Operator && !before.is("."));
    let until = range.end - usize::from(bare);
    (range.start..until, name())
}

/// The shown columns the rows are gathered by: `Some(None)` where they
/// aren't, `None` where it isn't by columns shown.
#[expect(
    clippy::option_option,
    reason = "not gathered, and gathered in a way not understood, differ"
)]
fn grouped_by(
    sigs: &[Sig<'_>],
    from: usize,
    shown: &[(Range<usize>, Shown<'_>)],
) -> Option<Option<Vec<usize>>> {
    let Some(group) = next_clause(sigs, from, &["group"]) else {
        return Some(None);
    };
    let start = group + 2;
    let after = [
        "having", "window", "order", "limit", "offset", "fetch", "for",
    ];
    let end = next_clause(sigs, start, &after).unwrap_or(sigs.len());
    let words = |range: Range<usize>| {
        let sigs = sigs.get(range).unwrap_or_default();
        sigs.iter().map(|sig| &*sig.name).collect::<Vec<_>>()
    };
    parted(sigs, start..end)
        .into_iter()
        .map(|range| {
            let by = words(range);
            let one = match by[..] {
                [one] => Some(one),
                _ => None,
            };
            if let Some(place) = one.and_then(|one| one.parse::<usize>().ok()) {
                return place.checked_sub(1).filter(|at| *at < shown.len());
            }
            shown
                .iter()
                .position(|(range, _)| words(range.clone()) == by)
                .or_else(|| {
                    let named = |(_, s): &(_, Shown<'_>)| s.name.as_deref() == one;
                    one.and_then(|_| shown.iter().position(named))
                })
        })
        .collect::<Option<Vec<usize>>>()
        .map(Some)
}

/// The bracket in `text` that closes one opened before it.
fn closing(text: &str) -> Option<usize> {
    let (mut depth, mut quoted) = (0_usize, false);
    for (at, c) in text.char_indices() {
        match c {
            '\'' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => match depth.checked_sub(1) {
                Some(left) => depth = left,
                None => return Some(at),
            },
            _ => {}
        }
    }
    None
}

/// `sql` in brackets where a comparison would otherwise take only its end.
fn tight(dialect: Dialect, sql: &str) -> String {
    let sigs = with_blanks(dialect, sql);
    let mut depth = 0_usize;
    let loose = sigs.iter().any(|sig| {
        if sig.is("(") {
            depth += 1;
        } else if sig.is(")") {
            depth = depth.saturating_sub(1);
        }
        let joins = sig.kind == TokenKind::Operator && !sig.is("::") && !sig.is(".");
        depth == 0 && (joins || (sig.kind == TokenKind::Keyword && !sig.is_name()))
    });
    if loose {
        format!("({sql})")
    } else {
        sql.to_owned()
    }
}

fn column_of<'c>(read: &Reads<'c>, name: &str) -> Option<&'c Column> {
    read.table.columns.iter().find(|c| *c.name == *name)
}

/// The one table read that has a column called `name`, and the column.
fn only<'c, 'r>(reads: &'r [Reads<'c>], name: &str) -> Option<(&'r Reads<'c>, &'c Column)> {
    let mut found = reads
        .iter()
        .filter_map(|read| Some((read, column_of(read, name)?)));
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PG: Dialect = Dialect::Postgres;
    const MONTHLY: &str = "SELECT date_trunc('month', f.departs_at) AS month, f.carrier, \
        count(*) AS flights\nFROM air.flights f\nWHERE f.cancelled = false\n\
        GROUP BY 1, 2\nHAVING count(*) > 3\nORDER BY 1 LIMIT 20;";

    fn behind(sql: &str) -> Behind<'_> {
        Behind::of(PG, sql).expect("it can be looked behind")
    }

    #[test]
    fn only_sums_and_counts_add_up() {
        for (figure, adds) in [
            ("count(*)", true),
            ("sum(amount)", true),
            ("sum(amount * rate) / 100.0", true),
            ("round(sum(amount), 2)", true),
            ("coalesce(sum(amount), 0)::numeric", true),
            ("sum(paid) - sum(refunded)", true),
            // One who came twice is in two of the rows.
            ("count(DISTINCT customer)", false),
            ("avg(amount)", false),
            ("max(amount)", false),
            ("sum(amount) / count(*)", false),
            ("100 * sum(late) / sum(all_of)", false),
            ("percentile_cont(0.5) WITHIN GROUP (ORDER BY amount)", false),
        ] {
            let sql = format!("SELECT reason, {figure} AS f FROM refunds GROUP BY 1");
            let made = if adds { Made::Sum } else { Made::Figure };
            assert_eq!(behind(&sql).made(), [Made::Kept, made], "{figure}");
        }
        // Rows as they are kept are nobody's sum.
        assert_eq!(
            behind("SELECT id, amount FROM refunds").made(),
            [Made::Kept; 2]
        );
    }

    #[test]
    fn the_rows_a_figure_was_made_of() {
        let held = [(0, Some("2026-10-01 00:00:00+00")), (1, None)];
        assert_eq!(
            behind(MONTHLY).rows(&held).unwrap(),
            "SELECT *\nFROM air.flights f\nWHERE f.cancelled = false\n  \
             AND date_trunc('month', f.departs_at) = '2026-10-01 00:00:00+00'\n  \
             AND f.carrier IS NULL"
        );
        // A figure is worked out of rows, never held against them.
        assert_eq!(behind(MONTHLY).rows(&[(2, Some("41"))]), None);
    }

    #[test]
    fn a_value_is_only_ever_a_value() {
        let sql = "SELECT name, count(*) FROM t GROUP BY name";
        assert_eq!(
            behind(sql).rows(&[(0, Some("o'x\\' OR true --"))]).unwrap(),
            "SELECT *\nFROM t\nWHERE name = E'o''x\\\\'' OR true --'"
        );
    }

    #[test]
    fn either_of_two_conditions_stays_together() {
        let sql = "SELECT a, sum(b) FROM t WHERE c = 1 OR d = :day GROUP BY a";
        assert_eq!(
            behind(sql).rows(&[(0, Some("x"))]).unwrap(),
            "SELECT *\nFROM t\nWHERE (c = 1 OR d = :day)\n  AND a = 'x'"
        );
        // What is compared is compared whole.
        let sql = "SELECT a || b AS both, count(*) FROM t GROUP BY 1";
        assert_eq!(
            behind(sql).rows(&[(0, Some("x"))]).unwrap(),
            "SELECT *\nFROM t\nWHERE (a || b) = 'x'"
        );
    }

    #[test]
    fn a_month_by_its_days() {
        let monthly = behind(MONTHLY);
        assert_eq!(monthly.step(0), Some(Step::Month));
        assert_eq!(monthly.step(1), None);
        let held = [(0, Some("2026-10-01"))];
        assert_eq!(
            monthly.stepped(0, Step::Day, &held).unwrap(),
            "SELECT date_trunc('day', f.departs_at) AS day,\n       f.carrier,\n       \
             count(*) AS flights\nFROM air.flights f\nWHERE f.cancelled = false\n  \
             AND date_trunc('month', f.departs_at) = '2026-10-01'\n\
             GROUP BY 1, 2\nORDER BY 1, 2"
        );
        let of_one = [(0, Some("2026-10-01")), (1, Some("AA"))];
        let days = monthly.stepped(0, Step::Day, &of_one).unwrap();
        assert!(days.starts_with(
            "SELECT date_trunc('day', f.departs_at) AS day,\n       count(*) AS flights\n"
        ));
        let dated = "SELECT date_trunc('day', (at))::date d, sum(x) s FROM t GROUP BY d";
        assert_eq!(
            behind(dated).stepped(0, Step::Week, &[]).unwrap(),
            "SELECT date_trunc('week', (at))::date AS week,\n       sum(x) AS s\nFROM t\n\
             GROUP BY 1\nORDER BY 1"
        );
        let hours = behind(dated).stepped(0, Step::Hour, &[]).unwrap();
        assert!(hours.starts_with("SELECT date_trunc('hour', (at)) AS hour"));
    }

    #[test]
    fn a_date_made_of_its_parts_is_that_month() {
        let made = behind(
            "SELECT make_date(year, month, 1) AS month, count(*) AS n FROM flights GROUP BY make_date(year, month, 1)",
        );
        assert_eq!(made.step(0), Some(Step::Month));
        assert_eq!(made.stepped(0, Step::Day, &[]), None);
        let years = made.stepped(0, Step::Year, &[]).unwrap();
        assert!(years.contains("date_trunc('year', make_date(year, month, 1))"));
        let one = |sql| behind(sql).step(0);
        assert_eq!(
            one("SELECT make_date(y, m, d), count(*) FROM t GROUP BY 1"),
            Some(Step::Day)
        );
        assert_eq!(
            one("SELECT make_date(y, 1, 1), count(*) FROM t GROUP BY 1"),
            Some(Step::Year)
        );
        assert_eq!(
            one("SELECT make_date(y, m, 1) + 3, count(*) FROM t GROUP BY 1"),
            None
        );
    }

    #[test]
    fn a_figure_by_something_else() {
        let held = [(0, Some("2026-10-01"))];
        assert_eq!(
            behind(MONTHLY)
                .broken_by("f.origin", "origin", None, &held)
                .unwrap(),
            "SELECT f.origin,\n       count(*) AS flights\nFROM air.flights f\n\
             WHERE f.cancelled = false\n  \
             AND date_trunc('month', f.departs_at) = '2026-10-01'\n\
             GROUP BY 1\nORDER BY 2 DESC"
        );
        let whole = behind("SELECT count(*), avg(x) FROM t");
        assert!(whole.sums_up);
        assert_eq!(
            whole.broken_by("at", "at", Some(Step::Month), &[]).unwrap(),
            "SELECT date_trunc('month', at) AS month,\n       count(*) AS count,\n       \
             avg(x) AS avg\nFROM t\nGROUP BY 1\nORDER BY 1"
        );
    }

    #[test]
    fn a_with_goes_along() {
        let sql =
            "WITH late AS (SELECT * FROM t WHERE d > 5)\nSELECT a, count(*) FROM late GROUP BY a";
        assert_eq!(
            behind(sql).rows(&[(0, Some("x"))]).unwrap(),
            "WITH late AS (SELECT * FROM t WHERE d > 5)\nSELECT *\nFROM late\nWHERE a = 'x'"
        );
    }

    #[test]
    fn how_many_of_each_value() {
        assert_eq!(
            behind("SELECT * FROM t WHERE x > 1 ORDER BY y LIMIT 5")
                .counted_by(3, "carrier", None)
                .unwrap(),
            "SELECT carrier,\n       count(*) AS rows\nFROM t\nWHERE x > 1\n\
             GROUP BY 1\nORDER BY 2 DESC"
        );
    }

    #[test]
    fn a_listing_over_time_and_summed_up() {
        let listing = behind("SELECT id, f.paid_at, f.fare paid FROM flights f WHERE f.x > 1");
        assert_eq!(
            listing.counted_by(1, "paid_at", Some(Step::Month)).unwrap(),
            "SELECT date_trunc('month', f.paid_at) AS month,\n       count(*) AS rows\n\
             FROM flights f\nWHERE f.x > 1\nGROUP BY 1\nORDER BY 1"
        );
        assert_eq!(
            listing.summed(2, "paid").unwrap(),
            "SELECT sum(f.fare) AS total,\n       avg(f.fare) AS average,\n       \
             min(f.fare) AS smallest,\n       max(f.fare) AS largest\nFROM flights f\n\
             WHERE f.x > 1"
        );
        assert_eq!(behind(MONTHLY).summed(2, "flights"), None);
    }

    #[test]
    fn what_isnt_understood_whole_is_left_alone() {
        for sql in [
            "SELECT a, count(*) FROM t GROUP BY a UNION SELECT b, 1 FROM u",
            "SELECT DISTINCT a FROM t",
            "SELECT a, sum(count(*)) OVER () FROM t GROUP BY a",
            "SELECT count(*) FROM t GROUP BY a",
            "SELECT a, b, count(*) FROM t GROUP BY ROLLUP (a, b)",
            "SELECT 1",
            "UPDATE t SET a = 1",
            "",
        ] {
            assert!(Behind::of(PG, sql).is_none(), "{sql}");
        }
        // A part of a time, not its start.
        let hour = behind("SELECT extract(hour from at) AS h, count(*) FROM t GROUP BY 1");
        assert_eq!(hour.step(0), None);
        // A cut in SQLite is a day and what is done to it.
        for (month, step) in [
            ("date(at,'start of month')", Some(Step::Month)),
            ("DATE(max(at, b), 'start of year')", Some(Step::Year)),
            ("date(at)", Some(Step::Day)),
            ("date(at, '+1 day')", None),
            // As models write them.
            ("strftime('%Y-%m-01', at)", Some(Step::Month)),
            ("STRFTIME('%Y-%m-01',max(at, b))", Some(Step::Month)),
            ("strftime('%Y-%m', at) || '-01'", Some(Step::Month)),
            ("substr(at, 1, 7) || '-01'", Some(Step::Month)),
            ("substr(o.at,1,7)||'-01'", Some(Step::Month)),
            ("strftime('%Y-%m-%d', at)", Some(Step::Day)),
            ("substr(at, 1, 10)", Some(Step::Day)),
            ("strftime('%Y', at) || '-01-01'", Some(Step::Year)),
            // No first day of anything, or something more done to it.
            ("strftime('%m', at)", None),
            ("strftime('%Y-%m', at)", None),
            ("strftime('%Y-%m-01', at, '-1 month')", None),
            ("substr(at, 1, 7)", None),
            ("substr(at, 1, 7) || '-15'", None),
            ("substr(at, 1, 7) || '-01' || b", None),
        ] {
            let sql = format!("SELECT {month} AS m, count(*) FROM t GROUP BY 1");
            let cut = Behind::of(Dialect::Sqlite, &sql).unwrap();
            assert_eq!(cut.step(0), step, "{month}");
        }
        // One written another way is read by another stretch all the same.
        let sql = "SELECT substr(at, 1, 7) || '-01' AS m, count(*) AS n FROM t GROUP BY 1";
        let days = Behind::of(Dialect::Sqlite, sql).unwrap();
        let days = days.stepped(0, Step::Day, &[]).unwrap();
        assert!(days.starts_with("SELECT date(at) AS day"), "{days}");
        let not_cut = behind("SELECT date_trunc('day', a) - b AS d, count(*) FROM t GROUP BY 1");
        assert_eq!(not_cut.step(0), None);
    }

    #[test]
    fn a_type_in_two_words_is_no_name() {
        let sql = "SELECT a::double precision, b::date d, count(*) n FROM t GROUP BY 1, 2";
        let read = behind(sql);
        let names: Vec<Option<&str>> = read
            .shown
            .iter()
            .map(|shown| shown.name.as_deref())
            .collect();
        assert_eq!(names, [None, Some("d"), Some("n")]);
    }

    #[test]
    fn another_order_keeps_the_same_rows() {
        assert_eq!(
            sorted(PG, "SELECT a, b FROM t ORDER BY a;", 1, true),
            "SELECT a, b FROM t\nORDER BY 2 DESC NULLS LAST"
        );
        assert_eq!(
            sorted(PG, "SELECT a, b FROM t ORDER BY a LIMIT 10", 0, false),
            "SELECT *\nFROM (\nSELECT a, b FROM t ORDER BY a LIMIT 10\n) AS answer\nORDER BY 1"
        );
        assert_eq!(
            sorted(PG, "SELECT a FROM t -- all of them", 0, false),
            "SELECT a FROM t\nORDER BY 1"
        );
    }
}
