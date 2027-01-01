//! A conversation as text someone else can look into: what was asked, how
//! it was read, each step, the query, what the model was sent and what it
//! said (the person asked, 2027-01-01: to hand one that went wrong to a
//! coding assistant). It leaves the app only as the person copies it
//! (`shell/debugging.rs`), and never holds a password or a key: none is in
//! what it is made from. Hosts and logins are taken out of it, and so are
//! values, as far as they can be told from the rest, unless they say
//! otherwise.

use std::fmt::{self, Write as _};
use std::sync::Arc;

use sequelizer_context::mask::Mask;
use sequelizer_context::result_text;
use sequelizer_engine::Protection;

use super::ask::{Asking, Ran};
use super::exchanges::Exchange;
use super::thinking::{receipt, took};
use super::{Assistant, State, Trace, Turn};

/// The most questions told, the newest.
const QUESTIONS: usize = 10;
/// The most rows of an answer told, where values are.
const ROWS: usize = 20;
/// How much of the app's own rules is told, to know them by.
const BEGINS: usize = 60;
/// Where a request's rows begin.
pub(super) const THE_ROWS: &str = "\n\nThe rows:\n";

impl Assistant {
    /// Whether anything was asked that a report could tell.
    pub(in crate::shell) const fn has_turns(&self) -> bool {
        !self.turns.is_empty()
    }

    /// The conversation shown, as text, on a Mac that runs `system`.
    pub(in crate::shell) fn report(&self, with_values: bool, system: Option<&str>) -> String {
        let known: Vec<_> = self
            .turns
            .iter()
            .filter_map(|turn| turn.ask.as_ref())
            .flat_map(|asking| asking.reading.known())
            .collect();
        let target = self
            .place
            .as_ref()
            .map(|place| place.connection.target().clone()); // names to look for
        let names = target.as_ref().map_or_else(Vec::new, |target| {
            let file = target.file.as_ref().map(|file| (&*file.path, "<file>"));
            [(&*target.host, "<host>"), (&*target.user, "<login>")]
                .into_iter()
                .chain(file)
                .collect()
        });
        let mask = Mask::names(names);
        let mask = if with_values {
            mask
        } else {
            let cells = self
                .turns
                .iter()
                .filter_map(|turn| turn.ask.as_ref()?.ran.as_ref())
                .flat_map(|ran| ran.listed.rows.iter())
                .flat_map(|row| row.iter().flatten().map(|cell| &**cell));
            mask.and_values(cells.chain(known.iter().map(|known| &*known.value)))
        };
        let mut report = Report {
            out: String::new(),
            mask,
            with_values,
        };
        // Writing to a String can't fail.
        report.whole(self, system).ok();
        report.out
    }
}

struct Report<'a> {
    out: String,
    mask: Mask<'a>,
    with_values: bool,
}

impl Report<'_> {
    fn whole(&mut self, assistant: &Assistant, system: Option<&str>) -> fmt::Result {
        let place = assistant.place.as_ref();
        writeln!(self.out, "# A conversation in Sequelizer, for debugging\n")?;
        writeln!(
            self.out,
            "- Sequelizer {}, macOS {}, {}",
            env!("CARGO_PKG_VERSION"),
            system.unwrap_or("?"),
            std::env::consts::ARCH
        )?;
        if let Some(place) = place {
            let protected = if place.protection() == Protection::Protected {
                "a protected environment"
            } else {
                "not protected"
            };
            writeln!(self.out, "- {}, {protected}", place.engine)?;
        }
        if let Some(rules) = &assistant.rules {
            writeln!(
                self.out,
                "- Model {}; access {:?}, reads {}; query text {}, rows {}",
                rules.model.as_deref().unwrap_or("none"),
                rules.access,
                if rules.unasked {
                    "run unasked"
                } else {
                    "wait for Run"
                },
                if rules.privacy.query_text {
                    "sent"
                } else {
                    "never sent"
                },
                match rules.privacy.sample_rows {
                    0 => "never sent".to_owned(),
                    rows => format!("sent, up to {rows}"),
                },
            )?;
        }
        writeln!(
            self.out,
            "- {}",
            if self.with_values {
                "Values from the database are in it. Hosts and logins are taken out."
            } else {
                "Values are taken out where they can be told from the rest: text in quotes is '\u{2026}', a number #, a value known \u{2039}value\u{203a}. Hosts and logins too."
            }
        )?;
        let from = assistant.turns.len().saturating_sub(QUESTIONS);
        if from > 0 {
            writeln!(self.out, "- The first {from} questions are left out")?;
        }
        let mut told: Option<(Arc<str>, String)> = None;
        for (at, turn) in assistant.turns.iter().enumerate().skip(from) {
            self.turn(at + 1, turn)?;
            for (step, exchange) in assistant.exchanges.of(turn.id).enumerate() {
                let name = format!("{}.{}", at + 1, step + 1);
                self.exchange(&name, exchange, &mut told)?;
            }
        }
        Ok(())
    }

    fn turn(&mut self, number: usize, turn: &Turn) -> fmt::Result {
        let question = self.mask.over(&turn.question);
        writeln!(self.out, "\n## {number}. {}\n", question.replace('\n', " "))?;
        let ended = match &turn.state {
            State::Working(doing) => format!("still working: {doing}"),
            State::Done => "done".to_owned(),
            State::Stopped(why) => format!("stopped: {}", self.mask.over(why)),
            State::Failed { trouble, .. } => {
                let said = format!("failed: {} {}", trouble.said, trouble.fix);
                self.mask.over(&said)
            }
        };
        writeln!(self.out, "- {ended}")?;
        let cost = receipt(turn.spend);
        if !cost.is_empty() {
            writeln!(self.out, "- {cost}, {}", turn.model)?;
        }
        if turn.earlier {
            writeln!(
                self.out,
                "- Opened again: what the model was sent then isn't here any more"
            )?;
        }
        if let Some(asking) = &turn.ask {
            self.asking(asking)?;
        }
        self.trace(&turn.trace)?;
        self.block("The answer", &turn.answer)
    }

    fn asking(&mut self, asking: &Asking) -> fmt::Result {
        writeln!(self.out, "- phase {:?}", asking.phase)?;
        let read = asking.reading.lines(&asking.reading.known());
        self.block("How it was read", &read)?;
        if !asking.trail.is_empty() {
            writeln!(self.out, "\n### Steps\n")?;
        }
        for step in &asking.trail {
            let what = self.mask.over(&step.what);
            let refused = if step.refused { " (refused)" } else { "" };
            let cost = match took(step.ms, step.spend) {
                cost if cost.is_empty() => cost,
                cost => format!(" [{cost}]"),
            };
            writeln!(self.out, "- {what}{refused}{cost}")?;
            if !step.thought.is_empty() {
                let thought = self.mask.over(&step.thought).replace('\n', "\n  > ");
                writeln!(self.out, "  > {thought}")?;
            }
        }
        // As the model wrote it, its values named, where they stay out.
        let sql = asking.written.as_ref().filter(|_| !self.with_values);
        let sql = sql.or(asking.sql.as_ref()).map_or("", |sql| &**sql);
        self.block("The query", sql)?;
        if let Some(ran) = &asking.ran {
            self.ran(asking, ran)?;
        }
        self.block("What it said of the rows", &asking.summary)?;
        self.block("The note", asking.note.as_deref().unwrap_or_default())?;
        self.block("Why it stopped", asking.why.as_deref().unwrap_or_default())?;
        if let Some(tried) = &asking.tried {
            self.block("What the server refused", &tried.sql)?;
            self.block("What the server said", &tried.said)?;
        }
        Ok(())
    }

    fn ran(&mut self, asking: &Asking, ran: &Ran) -> fmt::Result {
        let drawn = ran
            .drawn
            .as_ref()
            .map_or("no chart", |drawn| drawn.chart().name());
        let asked = asking.look.as_ref().map_or_else(
            || "no chart asked for".to_owned(),
            |look| format!("asked for as {}", look.written()),
        );
        writeln!(
            self.out,
            "\n### Its rows\n\n- {} rows{} in {} ms; {} went to the model\n- {drawn}; {asked}\n- columns: {}",
            ran.listed.rows.len(),
            if ran.more { " and more" } else { "" },
            ran.ms,
            ran.sent,
            ran.listed.columns.join(", "),
        )?;
        if !ran.withheld.is_empty() {
            writeln!(self.out, "- kept back as personal: {}", ran.withheld.len())?;
        }
        if !self.with_values {
            return Ok(());
        }
        let shown = ran.listed.rows.len().min(ROWS);
        let rows = ran.listed.rows.get(..shown).unwrap_or_default();
        let more = ran.more || ran.listed.rows.len() > shown;
        let text = result_text(&ran.listed.columns, rows, more, &ran.withheld);
        self.fenced(&text)
    }

    fn trace(&mut self, trace: &[Trace]) -> fmt::Result {
        if trace.is_empty() {
            return Ok(());
        }
        writeln!(self.out, "\n### Steps\n")?;
        for step in trace {
            let line = match step {
                Trace::Remembered { table, note } => format!("knew {table}: {note}"),
                Trace::Looked { tool, what } => format!("{tool} {what}"),
                Trace::Ran { sql, said, ok, how } => {
                    let went = if *ok { "ran" } else { "failed" };
                    format!("{} {went}: {sql} \u{2192} {said}", how.tool())
                }
                Trace::Thought {
                    said,
                    words,
                    ms,
                    spend,
                } => format!("{said} [{}] {words}", took(*ms, *spend)),
            };
            let line = self.mask.over(&line).replace('\n', "\n  ");
            writeln!(self.out, "- {line}")?;
        }
        Ok(())
    }

    /// One step as it was sent and answered. What it was told is given the
    /// first time alone: `told` is that, and the step it was given at.
    fn exchange(
        &mut self,
        name: &str,
        exchange: &Exchange,
        told: &mut Option<(Arc<str>, String)>,
    ) -> fmt::Result {
        let ms = u64::try_from(exchange.took.as_millis()).unwrap_or(u64::MAX);
        writeln!(
            self.out,
            "\n### Request {name} [{}]",
            took(ms, exchange.spend)
        )?;
        match told {
            // In the source, for the version said at the top.
            _ if exchange.fixed => {
                let begins: String = exchange.told.chars().take(BEGINS).collect();
                let long = exchange.told.len();
                writeln!(
                    self.out,
                    "\nRules: the app's own, {long} bytes, \"{begins}\u{2026}\""
                )?;
            }
            Some((before, at)) if *before == exchange.told => {
                writeln!(self.out, "\nRules: as for {at}")?;
            }
            _ => {
                self.block("Rules", &exchange.told)?;
                *told = Some((Arc::clone(&exchange.told), name.to_owned()));
            }
        }
        // Rows aren't in quotes, so they go whole.
        let words = match exchange.sent.words.split_once(THE_ROWS) {
            Some((before, _)) if !self.with_values => {
                format!("{before}{THE_ROWS}(left out, with what follows them)")
            }
            _ => exchange.sent.words.clone(), // put together with what was cut, above
        };
        self.block("Sent", &words)?;
        for found in &exchange.sent.found {
            match found {
                Ok(text) if self.with_values => self.block("A tool found", text)?,
                Ok(text) => {
                    let lines = text.lines().count();
                    writeln!(self.out, "\nA tool found: {lines} lines, left out")?;
                }
                Err(why) => self.block("A tool failed", why)?,
            }
        }
        match &exchange.said {
            Ok(said) => self.block("The model said", said),
            Err(why) => self.block("No reply", why),
        }
    }

    fn block(&mut self, title: &str, text: &str) -> fmt::Result {
        if text.trim().is_empty() {
            return Ok(());
        }
        write!(self.out, "\n**{title}**\n")?;
        let text = self.mask.over(text.trim());
        self.fenced(&text)
    }

    /// Between tildes: what is in it may hold fences of its own.
    fn fenced(&mut self, text: &str) -> fmt::Result {
        writeln!(self.out, "\n~~~~\n{}\n~~~~", text.trim_end())
    }
}
