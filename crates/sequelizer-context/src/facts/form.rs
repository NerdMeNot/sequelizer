//! The Knowledge tab's form as plain values: what a person typed or
//! picked in each field, from the facts and back. Building facts from it
//! checks every field and says which ones are wrong, so the form can mark
//! them; nothing else is kept.

use super::{
    Code, ColumnFacts, Currency, DatabaseFacts, Facts, Field, Filter, Join, Kind, LINE_CHARS, Line,
    Problem, SQL_CHARS, TERM_NAME_CHARS, Term, TestData, Time, Unit, Watch, Zone, check,
};
use crate::{Name, Table};

/// One column's row of the form.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ColumnForm {
    pub name: Box<str>,
    pub type_name: Box<str>,
    pub means: String,
    pub unit: Option<Unit>,
    pub currency: String,
    /// The zone it is stored in; empty for none.
    pub time: String,
    pub reported: String,
    /// `value = meaning; value = meaning`.
    pub codes: String,
    pub personal: bool,
    pub avoid: bool,
    /// Its other names, kept as they are.
    pub also: Vec<Box<str>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FilterForm {
    pub keep: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchForm {
    pub kind: Kind,
    /// Column names, separated by commas.
    pub columns: String,
    pub line: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct JoinForm {
    pub column: String,
    /// `schema.table.column`.
    pub to: String,
    pub note: String,
}

/// The whole form for one table.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Form {
    pub row: String,
    /// Column names, separated by commas.
    pub per: String,
    pub deprecated: bool,
    pub instead: String,
    pub leave_out: Vec<FilterForm>,
    /// One per column of the table, in its order, then any the facts name
    /// that the table no longer has.
    pub columns: Vec<ColumnForm>,
    pub watch: Vec<WatchForm>,
    pub joins: Vec<JoinForm>,
}

/// A field of the form, to mark it wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Slot {
    Row,
    Per,
    Instead,
    Keep(usize),
    Why(usize),
    Means(usize),
    Unit(usize),
    Currency(usize),
    Time(usize),
    Reported(usize),
    Codes(usize),
    WatchColumns(usize),
    WatchLine(usize),
    JoinColumn(usize),
    JoinTo(usize),
    JoinNote(usize),
}

/// What is wrong with one field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wrong {
    pub slot: Slot,
    pub why: String,
}

fn names(list: &[Box<str>]) -> String {
    list.join(", ")
}

/// "a = x; b = y; z" as its pairs: a piece with no `=` goes on the
/// meaning before it, so a meaning may hold a `;` (as `codes_text` writes
/// it) and still read back.
fn code_pairs(text: &str) -> Vec<String> {
    text.split(';')
        .fold(Vec::new(), |mut pairs: Vec<String>, piece| {
            match pairs.last_mut() {
                Some(last) if !piece.contains('=') => {
                    last.push(';');
                    last.push_str(piece);
                }
                _ => pairs.push(piece.to_owned()),
            }
            pairs
        })
        .into_iter()
        .map(|pair| pair.trim().to_owned())
        .filter(|pair| !pair.is_empty())
        .collect()
}

fn codes_text(codes: &[Code]) -> String {
    codes
        .iter()
        .map(|Code { value, means }| format!("{value} = {means}"))
        .collect::<Vec<_>>()
        .join("; ")
}

fn column_form(facts: Option<&ColumnFacts>, name: &str, type_name: &str) -> ColumnForm {
    let empty = ColumnFacts::named(name);
    let c = facts.unwrap_or(&empty);
    ColumnForm {
        name: name.into(),
        type_name: type_name.into(),
        means: c
            .means
            .as_ref()
            .map_or_else(String::new, ToString::to_string),
        unit: c.unit,
        currency: c.currency.map_or_else(String::new, |c| c.to_string()),
        time: c
            .time
            .as_ref()
            .map_or_else(String::new, |t| t.stored.to_string()),
        reported: c
            .time
            .as_ref()
            .and_then(|t| t.reported.as_ref())
            .map_or_else(String::new, ToString::to_string),
        codes: codes_text(&c.codes),
        personal: c.personal,
        avoid: c.avoid,
        also: c.also.clone(),
    }
}

impl Form {
    /// The form for `facts` about `table`: every column of the table,
    /// described or not.
    #[must_use]
    pub fn of(facts: &Facts, table: &Table) -> Self {
        let mut columns: Vec<ColumnForm> = table
            .columns
            .iter()
            .map(|c| column_form(facts.column(&c.name), &c.name, &c.type_name))
            .collect();
        // Facts about columns the table lost stay in view, to move or drop.
        columns.extend(
            facts
                .columns
                .iter()
                .filter(|f| !table.columns.iter().any(|c| c.name == f.name))
                .map(|f| column_form(Some(f), &f.name, "")),
        );
        Self {
            row: facts
                .row
                .as_ref()
                .map_or_else(String::new, ToString::to_string),
            per: names(&facts.per),
            deprecated: facts.deprecated.is_some(),
            instead: facts
                .deprecated
                .as_ref()
                .and_then(Option::as_ref)
                .map_or_else(String::new, ToString::to_string),
            leave_out: facts
                .leave_out
                .iter()
                .map(|f| FilterForm {
                    keep: f.keep.to_string(),
                    why: f.why.to_string(),
                })
                .collect(),
            columns,
            watch: facts
                .watch
                .iter()
                .map(|w| WatchForm {
                    kind: w.kind,
                    columns: names(&w.columns),
                    line: w.line.to_string(),
                })
                .collect(),
            joins: facts
                .joins
                .iter()
                .map(|j| JoinForm {
                    column: j.column.to_string(),
                    to: format!("{}.{}", j.to, j.to_column),
                    note: j
                        .note
                        .as_ref()
                        .map_or_else(String::new, ToString::to_string),
                })
                .collect(),
        }
    }

    /// The facts the form says, checked against `table`, or every field
    /// that is wrong.
    ///
    /// # Errors
    /// Each wrong field and why.
    pub fn build(&self, table: &Table) -> Result<Facts, Vec<Wrong>> {
        let mut wrong = Vec::new();
        let facts = Builder {
            table,
            wrong: &mut wrong,
        }
        .facts(self);
        // What only the table can say: units and zones that don't fit.
        for found in check(&facts, table) {
            if let Some(slot) = self.slot_of(&found.field, &found.problem) {
                wrong.push(Wrong {
                    slot,
                    why: found.problem.to_string(),
                });
            }
        }
        if wrong.is_empty() {
            Ok(facts)
        } else {
            Err(wrong)
        }
    }

    /// The form's field for a fact `check` found wrong. A fact naming a
    /// column the table lost isn't wrong in the form: it is shown as gone.
    fn slot_of(&self, field: &Field, problem: &Problem) -> Option<Slot> {
        if matches!(problem, Problem::ColumnGone(_)) {
            return None;
        }
        let at = |name: &str| self.columns.iter().position(|c| &*c.name == name);
        match field {
            Field::Unit(c) => at(c).map(Slot::Unit),
            Field::Currency(c) => at(c).map(Slot::Currency),
            Field::Time(c) => at(c).map(Slot::Time),
            _ => None,
        }
    }
}

struct Builder<'a> {
    table: &'a Table,
    wrong: &'a mut Vec<Wrong>,
}

impl Builder<'_> {
    fn fail(&mut self, slot: Slot, why: &dyn std::fmt::Display) {
        self.wrong.push(Wrong {
            slot,
            why: why.to_string(),
        });
    }

    /// A line, or `None` when the field is empty.
    fn line(&mut self, slot: Slot, text: &str, limit: usize) -> Option<Line> {
        if text.trim().is_empty() {
            return None;
        }
        Line::within(text, limit)
            .map_err(|e| self.fail(slot, &e))
            .ok()
    }

    /// Column names the table has, from `a, b`.
    fn columns(&mut self, slot: Slot, text: &str) -> Vec<Box<str>> {
        let list: Vec<&str> = text
            .split(',')
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .collect();
        let known: Vec<Box<str>> = list
            .iter()
            .filter_map(|name| {
                self.table
                    .columns
                    .iter()
                    .find(|c| c.name.eq_ignore_ascii_case(name))
                    .map(|c| c.name.clone())
            })
            .collect();
        if let Some(missing) = list.iter().find(|n| {
            !self
                .table
                .columns
                .iter()
                .any(|c| c.name.eq_ignore_ascii_case(n))
        }) {
            self.fail(slot, &format!("the table has no column {missing}"));
        }
        known
    }

    fn sql(&mut self, slot: Slot, text: &str) -> Option<Box<str>> {
        let text = text.trim();
        if text.is_empty() {
            self.fail(slot, &"it is empty");
            None
        } else if text.contains(['\n', '\r', ';']) {
            self.fail(slot, &"one expression on one line, with no `;`");
            None
        } else if text.chars().count() > SQL_CHARS {
            self.fail(slot, &format!("it is longer than {SQL_CHARS} characters"));
            None
        } else {
            Some(text.into())
        }
    }

    fn zone(&mut self, slot: Slot, text: &str) -> Option<Zone> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        let zone = Zone::new(text);
        if zone.is_none() {
            self.fail(
                slot,
                &"not a time zone's name, such as UTC or Europe/Berlin",
            );
        }
        zone
    }

    fn facts(mut self, form: &Form) -> Facts {
        let row = self.line(Slot::Row, &form.row, LINE_CHARS);
        let per = self.columns(Slot::Per, &form.per);
        let deprecated = form
            .deprecated
            .then(|| self.line(Slot::Instead, &form.instead, LINE_CHARS));
        let leave_out = form
            .leave_out
            .iter()
            .enumerate()
            .filter(|(_, f)| !(f.keep.trim().is_empty() && f.why.trim().is_empty()))
            .filter_map(|(at, f)| {
                let keep = self.sql(Slot::Keep(at), &f.keep);
                let why = self.line(Slot::Why(at), &f.why, LINE_CHARS);
                if why.is_none() && f.why.trim().is_empty() {
                    self.fail(Slot::Why(at), &"say why those rows are left out");
                }
                Some(Filter {
                    keep: keep?,
                    why: why?,
                })
            })
            .collect();
        let columns = form
            .columns
            .iter()
            .enumerate()
            .map(|(at, c)| self.column(at, c))
            .filter(|c| !c.is_empty())
            .collect();
        let watch = form
            .watch
            .iter()
            .enumerate()
            .filter(|(_, w)| !(w.line.trim().is_empty() && w.columns.trim().is_empty()))
            .filter_map(|(at, w)| {
                let columns = self.columns(Slot::WatchColumns(at), &w.columns);
                let line = self.line(Slot::WatchLine(at), &w.line, LINE_CHARS);
                if line.is_none() && w.line.trim().is_empty() {
                    self.fail(Slot::WatchLine(at), &"say what to watch out for");
                }
                Some(Watch {
                    kind: w.kind,
                    columns,
                    line: line?,
                })
            })
            .collect();
        let joins = form
            .joins
            .iter()
            .enumerate()
            .filter(|(_, j)| !(j.column.trim().is_empty() && j.to.trim().is_empty()))
            .filter_map(|(at, j)| self.join(at, j))
            .collect();
        Facts {
            row,
            per,
            deprecated,
            leave_out,
            columns,
            watch,
            joins,
        }
    }

    fn column(&mut self, at: usize, c: &ColumnForm) -> ColumnFacts {
        let means = self.line(Slot::Means(at), &c.means, LINE_CHARS);
        let currency = match c.currency.trim() {
            "" => None,
            code => {
                let currency = Currency::new(&code.to_ascii_uppercase());
                if currency.is_none() {
                    self.fail(Slot::Currency(at), &"a three-letter code, such as EUR");
                }
                currency
            }
        };
        let stored = self.zone(Slot::Time(at), &c.time);
        let reported = self.zone(Slot::Reported(at), &c.reported);
        if stored.is_none() && reported.is_some() {
            self.fail(
                Slot::Time(at),
                &"say where it is stored, then where it is reported",
            );
        }
        let codes = code_pairs(&c.codes)
            .into_iter()
            .filter_map(|pair| {
                let Some((value, means)) = pair.split_once('=') else {
                    // Only a first piece can lack `=`: later ones join it.
                    self.fail(
                        Slot::Codes(at),
                        &format!("write `{pair}` as value = meaning"),
                    );
                    return None;
                };
                let value = self.line(Slot::Codes(at), value, TERM_NAME_CHARS)?;
                let means = self.line(Slot::Codes(at), means, LINE_CHARS)?;
                Some(Code {
                    value: value.as_str().into(),
                    means,
                })
            })
            .collect();
        ColumnFacts {
            name: c.name.clone(),
            means,
            unit: c.unit,
            currency,
            time: stored.map(|stored| Time { stored, reported }),
            codes,
            personal: c.personal,
            avoid: c.avoid,
            also: c.also.clone(),
        }
    }

    fn join(&mut self, at: usize, j: &JoinForm) -> Option<Join> {
        let column = self.columns(Slot::JoinColumn(at), &j.column);
        if column.len() != 1 {
            if column.is_empty() && j.column.trim().is_empty() {
                self.fail(Slot::JoinColumn(at), &"name this table's column");
            } else if column.len() > 1 {
                self.fail(Slot::JoinColumn(at), &"one column");
            }
            return None;
        }
        let parts: Vec<&str> = j.to.split('.').map(str::trim).collect();
        let to = match parts.as_slice() {
            [schema, table, column] if [schema, table, column].iter().all(|p| !p.is_empty()) => {
                Some((Name::new(schema, table), Box::<str>::from(*column)))
            }
            _ => {
                self.fail(Slot::JoinTo(at), &"write it as schema.table.column");
                None
            }
        };
        let note = self.line(Slot::JoinNote(at), &j.note, LINE_CHARS);
        let (to, to_column) = to?;
        Some(Join {
            column: column.into_iter().next()?,
            to,
            to_column,
            note,
        })
    }
}

// ---- the database's form ----

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TestForm {
    /// `schema.table`.
    pub table: String,
    pub keep: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TermForm {
    pub name: String,
    /// Other words for it, split by commas: "sales, turnover".
    pub also: String,
    pub sql: String,
    pub means: String,
}

/// The form for the database's own facts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DatabaseForm {
    /// What the database is: not on the form, kept as it was.
    pub about: Vec<Line>,
    pub time: String,
    pub reported: String,
    pub money: Option<Unit>,
    pub currency: String,
    pub test_data: Vec<TestForm>,
    pub terms: Vec<TermForm>,
    /// The month the year starts in, 1 to 12; `None` when not said.
    pub year_starts: Option<u8>,
    /// A rule each.
    pub rules: Vec<String>,
}

/// A field of the database's form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DatabaseSlot {
    Time,
    Reported,
    Currency,
    TestTable(usize),
    TestKeep(usize),
    TestWhy(usize),
    TermName(usize),
    TermAlso(usize),
    TermSql(usize),
    TermMeans(usize),
    Rule(usize),
}

impl DatabaseForm {
    #[must_use]
    pub fn of(facts: &DatabaseFacts) -> Self {
        Self {
            time: facts
                .time
                .as_ref()
                .map_or_else(String::new, |t| t.stored.to_string()),
            reported: facts
                .time
                .as_ref()
                .and_then(|t| t.reported.as_ref())
                .map_or_else(String::new, ToString::to_string),
            money: facts.money.map(|(unit, _)| unit),
            currency: facts
                .money
                .and_then(|(_, c)| c)
                .map_or_else(String::new, |c| c.to_string()),
            test_data: facts
                .test_data
                .iter()
                .map(|t| TestForm {
                    table: t.table.to_string(),
                    keep: t.filter.keep.to_string(),
                    why: t.filter.why.to_string(),
                })
                .collect(),
            terms: facts
                .terms
                .iter()
                .map(|t| TermForm {
                    name: t.name.to_string(),
                    also: t
                        .also
                        .iter()
                        .map(Line::as_str)
                        .collect::<Vec<_>>()
                        .join(", "),
                    sql: t.sql.to_string(),
                    means: t.means.to_string(),
                })
                .collect(),
            about: facts.about.clone(),
            year_starts: facts.year_starts,
            rules: facts.rules.iter().map(ToString::to_string).collect(),
        }
    }

    /// The database's facts, or every field that is wrong.
    ///
    /// # Errors
    /// Each wrong field and why.
    pub fn build(&self) -> Result<DatabaseFacts, Vec<(DatabaseSlot, String)>> {
        let mut wrong: Vec<(DatabaseSlot, String)> = Vec::new();
        let mut fail = |slot, why: &str| wrong.push((slot, why.to_owned()));
        let zone = |text: &str| (!text.trim().is_empty()).then(|| Zone::new(text.trim()));
        let stored = match zone(&self.time) {
            Some(None) => {
                fail(DatabaseSlot::Time, "not a time zone's name, such as UTC");
                None
            }
            other => other.flatten(),
        };
        let reported = match zone(&self.reported) {
            Some(None) => {
                fail(
                    DatabaseSlot::Reported,
                    "not a time zone's name, such as Europe/Berlin",
                );
                None
            }
            other => other.flatten(),
        };
        if stored.is_none() && reported.is_some() {
            fail(DatabaseSlot::Time, "say where times are stored first");
        }
        let currency = match self.currency.trim() {
            "" => None,
            code => {
                let currency = Currency::new(&code.to_ascii_uppercase());
                if currency.is_none() {
                    fail(DatabaseSlot::Currency, "a three-letter code, such as EUR");
                }
                currency
            }
        };
        if currency.is_some() && self.money.is_none() {
            fail(DatabaseSlot::Currency, "pick cents or money first");
        }
        let test_data = self.test_data(&mut fail);
        let terms = self.terms(&mut fail);
        let rules = self.rules(&mut fail);
        if wrong.is_empty() {
            Ok(DatabaseFacts {
                // Not on the form: kept as it was.
                about: self.about.clone(),
                time: stored.map(|stored| Time { stored, reported }),
                money: self.money.map(|unit| (unit, currency)),
                test_data,
                terms,
                year_starts: self.year_starts.filter(|m| (1..=12).contains(m)),
                rules,
            })
        } else {
            Err(wrong)
        }
    }
}

fn line_of(text: &str, limit: usize) -> Result<Line, String> {
    Line::within(text, limit).map_err(|e| e.to_string())
}

fn sql_of(text: &str) -> Result<Box<str>, String> {
    let text = text.trim();
    if text.is_empty() {
        Err("it is empty".to_owned())
    } else if text.contains(['\n', '\r', ';']) {
        Err("one expression on one line, with no `;`".to_owned())
    } else if text.chars().count() > SQL_CHARS {
        Err(format!("it is longer than {SQL_CHARS} characters"))
    } else {
        Ok(text.into())
    }
}

impl DatabaseForm {
    fn test_data(&self, fail: &mut impl FnMut(DatabaseSlot, &str)) -> Vec<TestData> {
        let mut test_data = Vec::new();
        for (at, t) in self.test_data.iter().enumerate() {
            if t.table.trim().is_empty() && t.keep.trim().is_empty() && t.why.trim().is_empty() {
                continue;
            }
            let table = t
                .table
                .split_once('.')
                .filter(|(s, n)| !s.trim().is_empty() && !n.trim().is_empty() && !n.contains('.'))
                .map(|(s, n)| Name::new(s.trim(), n.trim()));
            let keep = sql_of(&t.keep);
            let why = line_of(&t.why, LINE_CHARS);
            if table.is_none() {
                fail(DatabaseSlot::TestTable(at), "write it as schema.table");
            }
            if let Err(e) = &keep {
                fail(DatabaseSlot::TestKeep(at), e);
            }
            if let Err(e) = &why {
                fail(DatabaseSlot::TestWhy(at), e);
            }
            if let (Some(table), Ok(keep), Ok(why)) = (table, keep, why) {
                test_data.push(TestData {
                    table,
                    filter: Filter { keep, why },
                });
            }
        }
        test_data
    }

    fn terms(&self, fail: &mut impl FnMut(DatabaseSlot, &str)) -> Vec<Term> {
        let mut terms = Vec::new();
        for (at, t) in self.terms.iter().enumerate() {
            if t.name.trim().is_empty() && t.sql.trim().is_empty() && t.means.trim().is_empty() {
                continue;
            }
            let name = line_of(&t.name, TERM_NAME_CHARS);
            let text = sql_of(&t.sql);
            let means = line_of(&t.means, LINE_CHARS);
            if let Err(e) = &name {
                fail(DatabaseSlot::TermName(at), e);
            }
            if let Err(e) = &text {
                fail(DatabaseSlot::TermSql(at), e);
            }
            if let Err(e) = &means {
                fail(DatabaseSlot::TermMeans(at), e);
            }
            let also: Result<Vec<Line>, String> = t
                .also
                .split(',')
                .map(str::trim)
                .filter(|w| !w.is_empty())
                .map(|w| line_of(w, TERM_NAME_CHARS))
                .collect();
            if let Err(e) = &also {
                fail(DatabaseSlot::TermAlso(at), e);
            }
            if let (Ok(name), Ok(also), Ok(sql), Ok(means)) = (name, also, text, means) {
                terms.push(Term {
                    name,
                    also,
                    sql,
                    means,
                });
            }
        }
        terms
    }

    fn rules(&self, fail: &mut impl FnMut(DatabaseSlot, &str)) -> Vec<Line> {
        let mut rules = Vec::new();
        for (at, rule) in self.rules.iter().enumerate() {
            if rule.trim().is_empty() {
                continue;
            }
            match line_of(rule.trim(), LINE_CHARS) {
                Ok(line) if rules.len() < super::RULES => rules.push(line),
                Ok(_) => fail(
                    DatabaseSlot::Rule(at),
                    &format!("at most {} rules", super::RULES),
                ),
                Err(e) => fail(DatabaseSlot::Rule(at), &e),
            }
        }
        rules
    }
}

#[cfg(test)]
impl Form {
    /// As [`Form::of`] gives it back: currencies upper case.
    fn normalised(self) -> Self {
        Self {
            columns: self
                .columns
                .into_iter()
                .map(|c| ColumnForm {
                    currency: c.currency.to_ascii_uppercase(),
                    ..c
                })
                .collect(),
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Column;

    fn orders() -> Table {
        Table::new(
            Name::new("public", "orders"),
            vec![
                Column::new("id", "bigint"),
                Column::new("total_cents", "integer"),
                Column::new("status", "text"),
                Column::new("placed_at", "timestamp with time zone"),
            ],
        )
    }

    #[test]
    fn the_form_reads_back_the_facts_it_was_made_from() {
        let mut form = Form::of(&Facts::default(), &orders());
        assert_eq!(form.columns.len(), 4);
        form.row = "One checkout.".into();
        form.per = "ID".into();
        form.leave_out.push(FilterForm {
            keep: "customer_id > 50".into(),
            why: "test accounts".into(),
        });
        form.columns[1].means = "Total including VAT.".into();
        form.columns[1].unit = Some(Unit::Cents);
        form.columns[1].currency = "eur".into();
        form.columns[2].codes = "pending = Not paid; shipped = Left the warehouse".into();
        form.columns[3].time = "UTC".into();
        form.columns[3].reported = "Europe/Berlin".into();
        form.watch.push(WatchForm {
            kind: Kind::Duplicates,
            columns: "status".into(),
            line: "Two rows say canceled.".into(),
        });
        form.joins.push(JoinForm {
            column: "id".into(),
            to: "billing.payments.order_id".into(),
            note: String::new(),
        });
        let facts = form.build(&orders()).unwrap();
        assert_eq!(
            facts.per,
            vec![Box::from("id")],
            "matched to the column's own spelling"
        );
        assert_eq!(
            facts.column("total_cents").unwrap().currency,
            Currency::new("EUR")
        );
        assert_eq!(facts.column("status").unwrap().codes.len(), 2);
        assert_eq!(facts.columns.len(), 3, "the undescribed id isn't kept");
        assert_eq!(
            Form::of(&facts, &orders()),
            Form {
                per: "id".into(),
                ..form.clone()
            }
            .normalised()
        );
    }

    #[test]
    fn a_code_meaning_with_a_semicolon_reads_back_unchanged() {
        let mut form = Form::of(&Facts::default(), &orders());
        form.columns[2].codes = "lost = Never arrived; refunded.; shipped = Gone".into();
        let facts = form.build(&orders()).unwrap();
        let codes = &facts.column("status").unwrap().codes;
        assert_eq!(codes.len(), 2);
        assert_eq!(codes[0].means.as_str(), "Never arrived; refunded.");
        // Opened again and saved untouched, the facts are the same.
        let again = Form::of(&facts, &orders()).build(&orders()).unwrap();
        assert_eq!(again, facts);
        assert_eq!(code_pairs("; a = b ;; c = d"), ["a = b ;", "c = d"]);
    }

    #[test]
    fn every_wrong_field_is_named() {
        let mut form = Form::of(&Facts::default(), &orders());
        form.row = "x".repeat(LINE_CHARS + 1);
        form.per = "id, colour".into();
        form.columns[2].unit = Some(Unit::Cents);
        form.columns[0].time = "Not a zone".into();
        form.columns[2].codes = "pending".into();
        form.watch.push(WatchForm {
            kind: Kind::Other,
            columns: String::new(),
            line: String::new(),
        });
        form.watch.push(WatchForm {
            kind: Kind::Other,
            columns: "status".into(),
            line: String::new(),
        });
        form.joins.push(JoinForm {
            column: "id".into(),
            to: "payments".into(),
            note: String::new(),
        });
        let slots: Vec<Slot> = form
            .build(&orders())
            .unwrap_err()
            .into_iter()
            .map(|w| w.slot)
            .collect();
        assert_eq!(
            slots,
            vec![
                Slot::Row,
                Slot::Per,
                Slot::Time(0),
                Slot::Codes(2),
                Slot::WatchLine(1),
                Slot::JoinTo(0),
                Slot::Unit(2),
            ]
        );
    }

    #[test]
    fn the_database_form_checks_its_fields() {
        let form = DatabaseForm {
            about: Vec::new(),
            time: "UTC".into(),
            reported: "Europe/Berlin".into(),
            money: Some(Unit::Cents),
            currency: "EUR".into(),
            test_data: vec![TestForm {
                table: "public.customers".into(),
                keep: "id > 50".into(),
                why: "internal accounts".into(),
            }],
            terms: vec![TermForm {
                name: "Revenue".into(),
                also: "sales, turnover".into(),
                sql: "SUM(total_cents)".into(),
                means: "What came in.".into(),
            }],
            year_starts: Some(4),
            rules: vec!["Void invoices never count as revenue".into()],
        };
        let facts = form.build().unwrap();
        assert_eq!(DatabaseForm::of(&facts), form);
        let bad = DatabaseForm {
            currency: "EURO".into(),
            terms: vec![TermForm {
                name: "Revenue".into(),
                also: String::new(),
                sql: "SUM(x); DROP TABLE y".into(),
                means: String::new(),
            }],
            ..form
        };
        let slots: Vec<DatabaseSlot> = bad
            .build()
            .unwrap_err()
            .into_iter()
            .map(|(s, _)| s)
            .collect();
        assert_eq!(
            slots,
            vec![
                DatabaseSlot::Currency,
                DatabaseSlot::TermSql(0),
                DatabaseSlot::TermMeans(0)
            ]
        );
    }
}
