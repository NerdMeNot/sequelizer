//! Build context with AI (U2–U4). Setup: which tables (the whole
//! database, a schema, an area), what is read (the catalog alone, or
//! sampled values too), where (this window's environment; a protected one
//! once the database's name is typed) and as whom (the window's login, in
//! the AI's read-only session); about how many tokens, dollars, seconds
//! and reads, before anything starts. Then five steps: the catalog, what
//! names and keys say, a draft of each table (one at a time, Pause and
//! Stop), a check of what can be checked against this environment's data,
//! and what is ready to review. Nothing is kept until a person keeps it:
//! each draft waits as its table's proposal.

use std::time::{Duration, Instant, SystemTime};

use gpui::{
    AnyElement, Context, Div, Entity, ParentElement, SharedString, Styled, div, prelude::*, px, rgb,
};
use sequelizer_context::Name;
use sequelizer_context::atlas::{self, Check, Mark, Source, judge, probes};
use sequelizer_context::facts::{self, Facts};
use sequelizer_engine::{AiAccess, Protection};
use sequelizer_store::Proposal;

use super::data::{self, Ready};
use super::{AtlasView, Page, heading, tint};
use crate::field::TextField;
use crate::shell::assistant::draft::{DraftAsk, Drafted, Probed};
use crate::theme::Palette;
use crate::theme::size::{RADIUS, RADIUS_LARGE, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, dot, segmented};

/// Rows a draft reads at most when it samples values.
const SAMPLE: u16 = 20;
/// About how long one table's draft takes.
const PER_TABLE: Duration = Duration::from_secs(6);
/// About how many tokens a draft writes back.
const WRITTEN: u64 = 400;

/// Which tables a build drafts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Within {
    Database,
    Schema(Box<str>),
    /// An area, by name.
    Area(Box<str>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind_ {
    Database,
    Schema,
    Area,
}

/// A table's place in a run.
#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    Waiting,
    Drafting,
    /// Drafted: this many facts proposed.
    Done(usize),
    Skipped(Box<str>),
}

/// The run's steps.
const STEPS: [&str; 5] = [
    "Read the catalog",
    "Work out what names and keys say",
    "Draft each table with AI",
    "Check what can be checked against the data",
    "Ready to review",
];

struct Run {
    tables: Vec<Name>,
    states: Vec<State>,
    /// The step running, 0 to 4; 5 when done.
    step: usize,
    /// Newest first: "orders: 6 facts proposed".
    feed: Vec<String>,
    paused: bool,
    stopped: bool,
    started: Instant,
    before: u8,
    /// Checks passed and failed.
    checks: (usize, usize),
    /// Drafted tables still to check, and what each check reads.
    to_check: Vec<(Name, Vec<atlas::Planned>)>,
    values: bool,
    /// Why the run ended early, if it did.
    trouble: Option<SharedString>,
}

/// The build's setup and its run.
#[derive(Default)]
pub(super) struct Building {
    within: Option<Within>,
    values: Option<bool>,
    /// The database's name, typed for a protected environment.
    confirm: Option<Entity<TextField>>,
    run: Option<Run>,
}

impl Building {
    pub(super) fn pick_schema(&mut self, schema: &str) {
        if self.run.as_ref().is_none_or(|r| r.step >= STEPS.len()) {
            self.run = None;
            self.within = Some(Within::Schema(schema.into()));
        }
    }

    fn within(&self) -> Within {
        self.within.clone().unwrap_or(Within::Database)
    }
}

impl Within {
    fn kind(&self) -> Kind_ {
        match self {
            Self::Database => Kind_::Database,
            Self::Schema(_) => Kind_::Schema,
            Self::Area(_) => Kind_::Area,
        }
    }

    fn words(&self) -> String {
        match self {
            Self::Database => "the whole database".to_owned(),
            Self::Schema(s) => format!("schema {s}"),
            Self::Area(a) => format!("the {a} area"),
        }
    }

    /// Its tables, left-out schemas' and those outside what the AI may
    /// read set aside.
    fn tables(&self, ready: &Ready) -> Vec<Name> {
        let Some(catalog) = ready.catalog.as_ref() else {
            return Vec::new();
        };
        let left = ready.left_out();
        let all = |n: &Name| !left.contains(&&*n.schema);
        match self {
            Self::Database => catalog
                .tables()
                .iter()
                .map(|t| t.name.clone())
                .filter(all)
                .collect(),
            Self::Schema(s) => catalog
                .tables()
                .iter()
                .filter(|t| *t.name.schema == **s)
                .map(|t| t.name.clone())
                .collect(),
            Self::Area(a) => ready
                .areas
                .iter()
                .find(|area| *area.name == **a)
                .map_or_default(|area| area.tables.clone()),
        }
    }
}

impl AtlasView {
    /// Whether sampled values may be read here, and if not, why.
    fn values_allowed(&self, ready: &Ready) -> Result<(), &'static str> {
        if self.scope.access == AiAccess::SuggestOnly {
            return Err("The AI may not read rows here (Settings › AI access)");
        }
        if ready.sample_rows == 0 {
            return Err("This connection sends no data values to the AI (Settings › AI privacy)");
        }
        Ok(())
    }

    fn protected(&self) -> bool {
        self.place
            .environment
            .as_ref()
            .is_none_or(|e| e.protection == Protection::Protected)
    }

    /// Starts the run: the setup said what, and the name is typed where
    /// it must be.
    pub(super) fn start_build(&mut self, cx: &mut Context<Self>) {
        let Some(ready) = self.ready() else {
            return;
        };
        if self.protected() {
            let typed = self
                .build
                .confirm
                .as_ref()
                .map(|f| f.read(cx).text().trim().to_owned());
            if typed.as_deref() != Some(&*self.place.database) {
                self.failed =
                    Some("Type the database's name to build on a protected environment.".into());
                cx.notify();
                return;
            }
        }
        let tables = self.build.within().tables(ready);
        let values = self.build.values.unwrap_or(false) && self.values_allowed(ready).is_ok();
        let states = tables
            .iter()
            .map(|t| {
                if ready.proposals.contains_key(t) {
                    State::Skipped("a proposal already waits".into())
                } else {
                    State::Waiting
                }
            })
            .collect();
        self.build.run = Some(Run {
            tables,
            states,
            step: 2,
            feed: Vec::new(),
            paused: false,
            stopped: false,
            started: Instant::now(),
            before: ready.understanding.percent,
            checks: (0, 0),
            to_check: Vec::new(),
            values,
            trouble: None,
        });
        self.failed = None;
        self.next_draft(cx);
    }

    /// Drafts the next waiting table, or goes on to the checks.
    fn next_draft(&mut self, cx: &mut Context<Self>) {
        let Some(run) = &mut self.build.run else {
            return;
        };
        if run.paused || run.stopped {
            cx.notify();
            return;
        }
        let Some(at) = run.states.iter().position(|s| *s == State::Waiting) else {
            run.step = 3;
            self.next_check(cx);
            return;
        };
        let Some(name) = run.tables.get(at).cloned() else {
            return;
        };
        let values = run.values;
        if let Some(state) = run.states.get_mut(at) {
            *state = State::Drafting;
        }
        let Some(ready) = self.ready() else {
            return;
        };
        let Some(table) = ready.catalog.as_ref().and_then(|c| c.get(&name)).cloned() else {
            self.drafted_one(
                at,
                &name,
                Err(sequelizer_ai::Trouble::new("Not in the catalog", "")),
                cx,
            );
            return;
        };
        let current = ready.facts(&name).map(|f| f.to_yaml().into());
        let ask = DraftAsk {
            table,
            current,
            values,
            note: None,
            whole_table: None,
        };
        let Some(assistant) = self.assistant.upgrade() else {
            return;
        };
        let atlas = cx.weak_entity();
        assistant.update(cx, |assistant, cx| {
            assistant.draft_knowledge(
                ask,
                move |drafted, cx| {
                    // A closed Atlas drops the draft.
                    atlas
                        .update(cx, |view, cx| view.drafted_one(at, &name, drafted, cx))
                        .ok();
                },
                cx,
            );
        });
        cx.notify();
    }

    /// A table's draft came back: kept as its proposal, its facts marked
    /// drafted, and what can be checked planned.
    fn drafted_one(&mut self, at: usize, name: &Name, drafted: Drafted, cx: &mut Context<Self>) {
        let Some(ready) = self.ready() else {
            return;
        };
        let kept = ready.facts(name).cloned().unwrap_or_default();
        // The store's job keeps its own copy of who drafted.
        let model = ready.model.clone();
        let environment = self.environment_name();
        let Some(run) = &mut self.build.run else {
            return;
        };
        let text = match drafted {
            Ok(text) => text,
            Err(trouble) => {
                let why: Box<str> = Box::clone(&trouble.said);
                if let Some(state) = run.states.get_mut(at) {
                    *state = State::Skipped(Box::clone(&why));
                }
                run.feed.insert(0, format!("{}: {why}", name.table));
                // No model, no key, or the month's limit: no use going on.
                if run.states.iter().all(|s| !matches!(s, State::Done(_))) && run.feed.len() >= 2 {
                    run.trouble = Some(why.to_string().into());
                    run.stopped = true;
                }
                self.next_draft(cx);
                return;
            }
        };
        let proposed = facts::read_table(&text).unwrap_or_default();
        let changes = facts::changes(&kept, &proposed);
        let n = changes.len();
        if let Some(state) = run.states.get_mut(at) {
            *state = State::Done(n);
        }
        run.feed.insert(
            0,
            match n {
                0 => format!("{}: nothing new to say", name.table),
                1 => format!("{}: 1 fact proposed", name.table),
                n => format!("{}: {n} facts proposed", name.table),
            },
        );
        if n > 0 && run.values {
            run.to_check.push((name.clone(), probes(&proposed)));
        }
        let values = run.values;
        let owned = name.clone();
        self.store_job(
            move |store, scope| {
                if changes.is_empty() {
                    return Ok(());
                }
                let at = SystemTime::now();
                let base = store.knowledge(scope, Some(&owned))?.map(|k| k.id);
                store.propose_knowledge(
                    scope,
                    Some(&owned),
                    &Proposal {
                        base,
                        text: text.clone(),
                        why: "Build context with AI".into(),
                        at,
                    },
                )?;
                let evidence: Box<str> = if values {
                    format!("Drafted from the catalog and {SAMPLE} sample rows on {environment}")
                        .into()
                } else {
                    "Drafted from the catalog alone".into()
                };
                let marks: Vec<(String, Mark)> = changes
                    .iter()
                    .filter(|c| c.after.is_some())
                    .map(|c| {
                        let mark = Mark::new(Source::Drafted, at)
                            .with_evidence(vec![Box::clone(&evidence)]);
                        let mark = match &model {
                            Some(m) => mark.by(m),
                            None => mark,
                        };
                        (data::proposed(&c.field), mark)
                    })
                    .collect();
                store.mark_facts(scope, &owned, &marks)
            },
            AtlasView::next_draft,
            cx,
        );
    }

    fn environment_name(&self) -> Box<str> {
        self.place
            .environment
            .as_ref()
            .map_or_else(|| "this connection".into(), |e| Box::clone(&e.name))
    }

    /// Runs the next check, or finishes.
    fn next_check(&mut self, cx: &mut Context<Self>) {
        let Some(run) = &mut self.build.run else {
            return;
        };
        if run.paused {
            cx.notify();
            return;
        }
        let next = loop {
            match run.to_check.last_mut() {
                None => break None,
                Some((_, planned)) if planned.is_empty() => {
                    run.to_check.pop();
                }
                Some((name, planned)) => break planned.pop().map(|p| (name.clone(), p)),
            }
        };
        let Some((name, planned)) = next.filter(|_| !run.stopped) else {
            run.step = STEPS.len();
            self.changed(cx);
            return;
        };
        let Some(assistant) = self.assistant.upgrade() else {
            return;
        };
        let sql = sequelizer_pg::atlas::probe_sql(&name, &planned.probe);
        let atlas = cx.weak_entity();
        assistant.update(cx, |assistant, cx| {
            assistant.probe(
                sql,
                move |probed, cx| {
                    atlas
                        .update(cx, |view, cx| view.checked_one(&name, &planned, probed, cx))
                        .ok();
                },
                cx,
            );
        });
        cx.notify();
    }

    /// A check came back: each field it settles is marked passed or
    /// failed on this environment.
    fn checked_one(
        &mut self,
        name: &Name,
        planned: &atlas::Planned,
        probed: Probed,
        cx: &mut Context<Self>,
    ) {
        let proposed = self
            .ready()
            .and_then(|r| r.proposals.get(name))
            .map(|(f, _)| f.clone());
        let environment = self.environment_name();
        let Some(run) = &mut self.build.run else {
            return;
        };
        let rows = match probed {
            Ok(rows) => rows,
            Err(trouble) => {
                run.feed.insert(
                    0,
                    format!("{}: couldn't check: {}", name.table, trouble.said),
                );
                self.next_check(cx);
                return;
            }
        };
        // Read before the proposal was: the draft's own facts.
        let proposed: Facts = proposed.unwrap_or_default();
        let Some(seen) = sequelizer_pg::atlas::seen(&planned.probe, &rows) else {
            self.next_check(cx);
            return;
        };
        let judged = judge(planned, &proposed, &seen);
        let at = SystemTime::now();
        let checks: Vec<(String, Check)> = judged
            .into_iter()
            .map(|(field, ok, note)| {
                if ok {
                    run.checks.0 += 1;
                } else {
                    run.checks.1 += 1;
                    run.feed.insert(
                        0,
                        format!("{}: {} failed: {note}", name.table, field.label()),
                    );
                }
                (
                    data::proposed(&field),
                    Check {
                        environment: Box::clone(&environment),
                        at,
                        ok,
                        note: note.into(),
                    },
                )
            })
            .collect();
        let owned = name.clone();
        self.store_job(
            move |store, scope| store.check_facts(scope, &owned, &checks),
            AtlasView::next_check,
            cx,
        );
    }

    fn pause(&mut self, cx: &mut Context<Self>) {
        let Some(run) = &mut self.build.run else {
            return;
        };
        run.paused = !run.paused;
        let (paused, step) = (run.paused, run.step);
        if !paused {
            if step == 2 {
                self.next_draft(cx);
            } else {
                self.next_check(cx);
            }
        }
        cx.notify();
    }

    pub(super) fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(run) = &mut self.build.run {
            run.stopped = true;
            run.paused = false;
            for state in &mut run.states {
                if *state == State::Waiting {
                    *state = State::Skipped("stopped".into());
                }
            }
            // A draft or check under way finishes and ends the run.
            if !run.states.contains(&State::Drafting) {
                run.step = STEPS.len();
                self.changed(cx);
            }
        }
        cx.notify();
    }

    pub(super) fn build_page(
        &self,
        ready: &Ready,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let page = div()
            .id("atlas-build")
            .size_full()
            .overflow_y_scroll()
            .px(px(S6))
            .py(px(S4))
            .flex()
            .flex_col()
            .gap(px(S4));
        match &self.build.run {
            None => page.child(self.setup(ready, palette, cx)),
            Some(run) if run.step < STEPS.len() => page.child(Self::progress(run, palette, cx)),
            Some(run) => page.child(Self::done(run, ready, palette, cx)),
        }
        .into_any_element()
    }

    /// Tokens, cost, time and reads the build would take, in a line.
    fn estimate(&self, ready: &Ready) -> String {
        let tables = self.build.within().tables(ready);
        let values = self.build.values.unwrap_or(false) && self.values_allowed(ready).is_ok();
        let catalog = ready.catalog.as_ref();
        let tokens: u64 = tables
            .iter()
            .filter_map(|n| catalog.and_then(|c| c.get(n)))
            .map(|t| {
                let current = ready.facts(&t.name).map_or_default(Facts::to_yaml);
                crate::shell::table::knowledge::draft::estimate(
                    t,
                    &current,
                    values.then_some(SAMPLE),
                )
            })
            .sum();
        let dollars = ready
            .model
            .as_deref()
            .and_then(crate::settings::catalog_model)
            .and_then(sequelizer_ai::ModelInfo::price_per_million)
            .map(|(i, o)| {
                let n = u64::try_from(tables.len()).unwrap_or(0);
                // Token totals are far below f64's exact integer range.
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "token counts are far below 2^52"
                )]
                let (input, output) = (tokens as f64, (n * WRITTEN) as f64);
                (input * i + output * o) / 1e6
            });
        let seconds = PER_TABLE.as_secs() * u64::try_from(tables.len()).unwrap_or(0);
        let audited = if values { tables.len() * 2 } else { 0 };
        format!(
            "about {} tokens{} · about {} · {} reads",
            crate::units::compact(tokens + WRITTEN * u64::try_from(tables.len()).unwrap_or(0)),
            dollars.map_or_else(String::new, |d| format!(" · ${d:.2}")),
            crate::units::secs_said(seconds),
            audited,
        )
    }

    /// The whole database, a schema or an area, and how many tables.
    fn scope_choice(&self, ready: &Ready, palette: &Palette, cx: &Context<Self>) -> Div {
        let within = self.build.within();
        let tables = within.tables(ready);
        let catalog = ready.catalog.as_ref();
        let schemas: Vec<Box<str>> = {
            let mut s: Vec<Box<str>> = catalog.map_or_default(|c| {
                c.tables()
                    .iter()
                    .map(|t| Box::clone(&t.name.schema))
                    .collect()
            });
            s.dedup();
            s
        };
        let areas: Vec<Box<str>> = ready
            .areas
            .iter()
            .filter(|a| !a.left_out)
            .map(|a| Box::clone(&a.name))
            .collect();
        let chips = |names: &[Box<str>], kind: Kind_| {
            div()
                .pt(px(S2))
                .flex()
                .flex_wrap()
                .gap(px(S1))
                .children(names.iter().enumerate().map(|(at, n)| {
                    let on = match (&within, kind) {
                        (Within::Schema(s), Kind_::Schema) => s == n,
                        (Within::Area(a), Kind_::Area) => a == n,
                        _ => false,
                    };
                    let name = Box::clone(n);
                    div()
                        .id(SharedString::from(format!("build-pick-{at}")))
                        .px(px(S2))
                        .py(px(2.))
                        .rounded(px(RADIUS))
                        .border_1()
                        .border_color(rgb(if on { palette.accent } else { palette.border }))
                        .when(on, |d| d.bg(tint(palette.accent, 0.12)))
                        .small()
                        .cursor_pointer()
                        .child(n.to_string())
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.build.within = Some(match kind {
                                Kind_::Schema => Within::Schema(Box::clone(&name)),
                                Kind_::Area | Kind_::Database => Within::Area(Box::clone(&name)),
                            });
                            cx.notify();
                        }))
                }))
        };
        div()
            .child(segmented(
                palette,
                "build-within",
                [
                    (Kind_::Database, "Whole database", None),
                    (Kind_::Schema, "A schema", None),
                    (Kind_::Area, "An area", None),
                ],
                within.kind(),
                cx,
                |view: &mut Self, kind, _, cx| {
                    let first_schema = view
                        .ready()
                        .and_then(|r| r.catalog.as_ref())
                        .and_then(|c| c.tables().first())
                        .map(|t| Box::clone(&t.name.schema));
                    let first_area = view
                        .ready()
                        .and_then(|r| r.areas.first())
                        .map(|a| Box::clone(&a.name));
                    view.build.within = match kind {
                        Kind_::Database => Some(Within::Database),
                        Kind_::Schema => first_schema.map(Within::Schema),
                        Kind_::Area => first_area.map(Within::Area),
                    };
                    cx.notify();
                },
            ))
            .when(within.kind() == Kind_::Schema, |d| {
                d.child(chips(&schemas, Kind_::Schema))
            })
            .when(within.kind() == Kind_::Area, |d| {
                d.child(chips(&areas, Kind_::Area))
            })
            .child(
                div()
                    .pt(px(S1))
                    .small()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(format!(
                        "{} tables in {}; tables already waiting on a proposal are left alone",
                        tables.len(),
                        within.words()
                    )),
            )
    }

    /// Catalog only, or sampled values too, and what each sends.
    fn reads_choice(&self, ready: &Ready, palette: &Palette, cx: &Context<Self>) -> Div {
        let values_ok = self.values_allowed(ready);
        let values = self.build.values.unwrap_or(false) && values_ok.is_ok();
        div()
            .child(segmented(
                palette,
                "build-values",
                [(false, "Catalog only", None), (true, "Catalog and sampled values", None)],
                values,
                cx,
                |view: &mut Self, values, _, cx| {
                    view.build.values = Some(values);
                    cx.notify();
                },
            ))
            .child(div().pt(px(S1)).small().text_color(rgb(palette.muted)).child(match values_ok {
                Err(why) => why.to_owned(),
                Ok(()) if values => format!(
                    "Up to {SAMPLE} rows a table go to the model; checks read counts and ranges, which stay on this Mac. Personal columns are withheld."
                ),
                Ok(()) => "Names, types, keys and comments only: no row is read.".to_owned(),
            }))
    }

    /// This window's environment, the others to build from, and the
    /// confirmation a protected one asks for.
    fn where_choice(&self, ready: &Ready, palette: &Palette) -> Div {
        let env = self.place.environment.as_ref();
        div()
            .flex()
            .flex_col()
            .gap(px(S1))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .children(env.map(|e| dot(palette.hue(e.hue), 8.)))
                    .child(div().semibold().child(env.map_or_else(|| "This connection".to_owned(), |e| e.name.to_string())))
                    .child(div().small().text_color(rgb(palette.muted)).child("this window's")),
            )
            .children(ready.members.iter().filter(|m| Some(&m.saved.environment) != env && !m.saved.replica).map(|m| {
                div().small().text_color(rgb(palette.muted)).child(format!("{}: open its window to build there", m.saved.environment.name))
            }))
            .when(self.protected(), |d| {
                d.child(div().small().text_color(rgb(palette.warning)).child(format!(
                    "Protected: type {} to build here. What it learns is shared by every environment.",
                    self.place.database
                )))
                .children(self.build.confirm.clone().map(|f| div().w(px(260.)).child(f)))
            })
    }

    fn setup(&self, ready: &Ready, palette: &Palette, cx: &Context<Self>) -> Div {
        let tables = self.build.within().tables(ready);
        let model = ready.model.as_deref().map_or_else(
            || "No model for answers yet: set one up in Settings › AI.".to_owned(),
            |m| format!("Drafted by {m}"),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(div().headline().child("Build context with AI"))
            .child(div().text_color(rgb(palette.muted)).child(
                "Drafts facts for each table, checks what it can against the data, and waits for you: nothing is kept until you keep it.",
            ))
            .child(
                div()
                    .max_w(px(820.))
                    .flex()
                    .items_start()
                    .gap(px(S4))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(S4))
                            .pb(px(S2))
                            .rounded(px(RADIUS_LARGE))
                            .border_1()
                            .border_color(rgb(palette.border))
                            .bg(rgb(palette.work))
                            .child(row("Tables", self.scope_choice(ready, palette, cx), palette))
                            .child(row("Reads", self.reads_choice(ready, palette, cx), palette))
                            .child(row("Where", self.where_choice(ready, palette), palette))
                            .child(row(
                                "As",
                                div().child(format!("{}, in a read-only session; every read audited", self.place.login)),
                                palette,
                            ))
                            .child(row("About", div().tabular().child(self.estimate(ready)), palette))
                            .child(row("Model", div().small().child(model), palette)),
                    )
                    .child(plan(palette)),
            )
            .child(
                div()
                    .flex()
                    .gap(px(S2))
                    .child(
                        Button::new("build-start", "Start")
                            .kind(Kind::Primary)
                            .disabled(tables.is_empty() || ready.model.is_none())
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.start_build(cx))),
                    )
                    .child(
                        Button::new("build-cancel", "Cancel")
                            .kind(Kind::Quiet)
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.show(Page::Map, cx))),
                    ),
            )
            .children(self.failed.as_ref().map(|why| div().small().text_color(rgb(palette.danger)).child(why.clone())))
    }

    fn progress(run: &Run, palette: &Palette, cx: &Context<Self>) -> Div {
        let drafted = run
            .states
            .iter()
            .filter(|s| matches!(s, State::Done(_)))
            .count();
        let steps = STEPS.iter().enumerate().map(|(i, s)| {
            let (mark, color) = match i.cmp(&run.step) {
                std::cmp::Ordering::Less => ("✓", palette.ok),
                std::cmp::Ordering::Equal => (if run.paused { "Ⅱ" } else { "•" }, palette.accent),
                std::cmp::Ordering::Greater => ("", palette.muted),
            };
            let detail = match i {
                2 => format!(" · {drafted} of {}", run.tables.len()),
                3 if run.values => format!(" · {} passed, {} failed", run.checks.0, run.checks.1),
                3 => " · skipped: catalog only".to_owned(),
                _ => String::new(),
            };
            div()
                .flex()
                .gap(px(S2))
                .when(i == run.step, crate::theme::ty::Type::semibold)
                .child(div().w(px(14.)).text_color(rgb(color)).child(mark))
                .child(
                    div()
                        .tabular()
                        .text_color(rgb(if i > run.step {
                            palette.muted
                        } else {
                            palette.work_text
                        }))
                        .child(format!("{s}{detail}")),
                )
        });
        let elapsed = run.started.elapsed().as_secs();
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(div().flex_1().flex().flex_col().child(div().headline().child("Building context")).child(
                        div().tabular().text_color(rgb(palette.muted)).child(format!(
                            "{drafted} of {} tables drafted · {}",
                            run.tables.len(),
                            crate::units::secs_said(elapsed)
                        )),
                    ))
                    .child(
                        Button::new("build-pause", if run.paused { "Go on" } else { "Pause" })
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.pause(cx))),
                    )
                    .child(
                        Button::new("build-stop", "Stop")
                            .kind(Kind::Quiet)
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| view.stop(cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(S6))
                    .child(div().w(px(340.)).flex_none().flex().flex_col().gap(px(S2)).children(steps))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(S3))
                            .child(div().flex().flex_wrap().gap(px(3.)).children(tiles(run, palette)))
                            .child(heading("AS IT GOES", palette))
                            .children(run.feed.iter().take(12).map(|line| div().small().child(line.clone()))),
                    ),
            )
            .child(div().small().text_color(rgb(palette.muted)).child(
                "Each draft waits as its table's proposal; nothing reaches an answer until you keep it.",
            ))
    }

    fn done(run: &Run, ready: &Ready, palette: &Palette, cx: &Context<Self>) -> Div {
        let drafted = run
            .states
            .iter()
            .filter(|s| matches!(s, State::Done(_)))
            .count();
        let proposed: usize = run
            .states
            .iter()
            .map(|s| if let State::Done(n) = s { *n } else { 0 })
            .sum();
        let after = data::if_kept(ready);
        let skipped: Vec<String> = run
            .tables
            .iter()
            .zip(&run.states)
            .filter_map(|(n, s)| match s {
                State::Skipped(why) => Some(format!("{}: {why}", n.table)),
                _ => None,
            })
            .collect();
        let unsettled: Vec<Name> = run
            .tables
            .iter()
            .filter(|n| {
                ready
                    .understanding
                    .table(n)
                    .is_some_and(|t| !t.gaps.is_empty())
            })
            .cloned()
            .collect();
        let questions = unsettled.len().min(atlas::AT_MOST);
        let figure = |n: String, what: &'static str| {
            div()
                .flex()
                .flex_col()
                .child(div().headline().tabular().child(n))
                .child(div().small().text_color(rgb(palette.muted)).child(what))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(div().headline().child(if run.stopped { "Stopped" } else { "Context built" }))
            .children(run.trouble.as_ref().map(|t| div().text_color(rgb(palette.danger)).child(t.clone())))
            .child(
                div()
                    .flex()
                    .gap(px(S6))
                    .child(figure(drafted.to_string(), "tables drafted"))
                    .child(figure(proposed.to_string(), "facts proposed"))
                    .child(figure(run.checks.0.to_string(), "checks passed"))
                    .child(figure(run.checks.1.to_string(), "checks failed"))
                    .child(figure(format!("{}% → {after}%", run.before), "understood, once you keep them")),
            )
            .when(!skipped.is_empty(), |d| {
                d.child(heading("LEFT ALONE", palette)).children(skipped.iter().take(8).map(|s| div().small().child(s.clone())))
            })
            .when(questions > 0, |d| {
                d.child(heading("IT COULDN'T SETTLE", palette)).child(div().small().child(format!(
                    "{} tables still have columns no draft could explain: a few questions settle them.",
                    unsettled.len()
                )))
            })
            .child(
                div()
                    .flex()
                    .gap(px(S2))
                    .child(
                        Button::new("build-review", "Review now")
                            .kind(Kind::Primary)
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.build.run = None;
                                view.show(Page::Review, cx);
                            })),
                    )
                    .when(questions > 0, |d| {
                        d.child(
                            Button::new("build-answer", format!("Answer {questions} questions"))
                                .render(palette)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.build.run = None;
                                    view.teach(Some(unsettled.clone()), cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("build-later", "Later")
                            .kind(Kind::Quiet)
                            .render(palette)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.build.run = None;
                                view.show(Page::Map, cx);
                            })),
                    ),
            )
    }

    /// The typed name's field, made when a protected build's setup shows.
    pub(super) fn ready_confirm(&mut self, cx: &mut Context<Self>) {
        if self.build.confirm.is_none() && self.protected() {
            let appearance = self.appearance;
            let hint = self.place.database.to_string();
            self.build.confirm = Some(cx.new(|cx| {
                TextField::new("", cx)
                    .with_placeholder(&hint)
                    .with_appearance(appearance)
            }));
        }
    }
}

/// One row of the build's setup: a label and what is chosen.
fn row(label: &'static str, value: impl IntoElement, palette: &Palette) -> Div {
    div()
        .py(px(S2))
        .flex()
        .items_start()
        .gap(px(S3))
        .border_t_1()
        .border_color(rgb(palette.line))
        .child(
            div()
                .w(px(90.))
                .pt(px(3.))
                .flex_none()
                .text_color(rgb(palette.muted))
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(value))
}

/// The build's steps, beside its setup.
fn plan(palette: &Palette) -> Div {
    div()
        .w(px(260.))
        .flex_none()
        .p(px(S3))
        .flex()
        .flex_col()
        .gap(px(S2))
        .rounded(px(RADIUS_LARGE))
        .bg(tint(palette.muted, 0.06))
        .child(heading("THE PLAN", palette))
        .children(STEPS.iter().enumerate().map(|(i, s)| {
            div()
                .flex()
                .gap(px(S2))
                .small()
                .child(
                    div()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(format!("{}", i + 1)),
                )
                .child(*s)
        }))
}

/// A tile a table, filled as its draft comes in.
fn tiles<'a>(run: &'a Run, palette: &'a Palette) -> impl Iterator<Item = gpui::Stateful<Div>> + 'a {
    run.tables
        .iter()
        .zip(&run.states)
        .enumerate()
        .map(|(at, (name, state))| {
            let (fill, border) = match state {
                State::Done(_) => (rgb(palette.accent).into(), None),
                State::Drafting => (tint(palette.accent, 0.4), Some(palette.accent)),
                State::Waiting => (tint(palette.muted, 0.10), None),
                State::Skipped(_) => (tint(palette.muted, 0.0), Some(palette.muted)),
            };
            div()
                .id(SharedString::from(format!("build-tile-{at}")))
                .size(px(18.))
                .rounded(px(4.))
                .bg(fill)
                .when_some(border, |d, b| {
                    d.border_1().border_dashed().border_color(rgb(b))
                })
                .tooltip(crate::ui::tip(
                    name.to_string(),
                    None,
                    crate::theme::Appearance::Light,
                ))
        })
}
