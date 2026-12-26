//! Editing one statement in the SQL editor with the model's help: say
//! what to change in a bar that opens above the statement, and the change
//! lands in place, added lines tinted and removed ones struck through
//! between them, to keep (⌘↵) or undo (esc); typing again refines it.
//! Nothing runs; the model sees the statement and the catalog, never rows.
//! Plain words where a statement goes ("refunds per month by reason") are
//! written as one in their place, tried on the planner before it is shown.

use std::ops::Range;
use std::sync::Arc;

use gpui::{
    App, AppContext as _, AsyncApp, Context, Div, Entity, EventEmitter, FocusHandle,
    Focusable as _, KeyBinding, Subscription, Task, Window, actions, div, prelude::*, px, rgb,
};
use sequelizer_ai::{Conversation, Spend, Tool, Trouble};
use sequelizer_context::{Brief, Budget, Catalog, Part};
use sequelizer_engine::plan::{Effect, Explain};
use sequelizer_sql::{changes_rows, changes_structure, without_home};

use super::{MAX_STEPS, Place, Rules, look_up, read_rules, record_spend, trouble};
use crate::ai::{self, Key};
use crate::assets::Icon;
use crate::db::Connection;
use crate::field::{FieldEvent, TextField};
use crate::io::Io;
use crate::settings::Page;
use crate::theme::size::{ICON_SMALL, RADIUS, S1, S2};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, icon, tip};
use crate::windows;

/// Changes asked for often, offered before anything is typed: words any
/// statement can take, whatever its tables.
const COMMON: [&str; 4] = [
    "Tidy the layout",
    "Add LIMIT 100",
    "Count the rows instead",
    "Make it faster",
];

/// The editor's rows the bar takes, above the statement.
pub const ROOM_ROWS: usize = 4;

actions!(inline_edit, [Keep, Discard]);

const CONTEXT: &str = "InlineEdit";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-enter", Keep, Some(CONTEXT)),
        KeyBinding::new("escape", Discard, Some(CONTEXT)),
    ]);
}

pub enum EditEvent {
    /// Show `after` in place of `range`, if it still holds `before`
    /// (a change already shown is undone first).
    Propose {
        range: Range<usize>,
        before: Box<str>,
        after: Box<str>,
    },
    /// Keep the change shown.
    Keep,
    /// Undo any change shown, and close.
    Close,
}

enum Stage {
    /// Waiting for what to change.
    Asking,
    Working,
    Ready {
        /// What it was asked, so ↵ on the same words keeps it.
        asked: Box<str>,
        after: Box<str>,
        note: Box<str>,
        spend: Spend,
        model: Box<str>,
    },
    Failed {
        trouble: Trouble,
        /// The page of Settings › General that puts it right, if one does.
        settings: Option<Page>,
    },
    /// No statement: what it asks back, or why it can't be done.
    Said(Box<str>),
    /// The model's statement is the one there: nothing to show. Its
    /// words, if it said any.
    Unchanged(Box<str>),
}

/// The statement before, in the planner's eyes: not asked yet, or its
/// rows and cost (none if it couldn't be planned).
#[derive(Debug, Clone, Copy)]
enum Was {
    Unplanned,
    Planned(Option<(f64, f64)>),
}

pub struct InlineEdit {
    field: Entity<TextField>,
    /// The statement's place in the editor and its text when asked, and
    /// its text as last proposed, which the next words refine.
    range: Range<usize>,
    before: Box<str>,
    current: Box<str>,
    place: Place,
    catalog: Arc<Catalog>,
    /// Whether the tables are still being read, and what was asked
    /// meanwhile: it goes once they are.
    reading: bool,
    waits: Option<Box<str>>,
    stage: Stage,
    task: Option<Task<()>>,
    apply_when_ready: bool,
    /// The person's connection, to plan the change (nothing runs), what
    /// the plan says, and the planning under way.
    connection: Option<Connection>,
    /// What the statement before reached in its plan.
    was: Was,
    /// Whether it writes a statement of its own, where there was none.
    writes: bool,
    effect: Option<Effect>,
    planning: Option<Task<()>>,
    _events: Subscription,
}

impl EventEmitter<EditEvent> for InlineEdit {}

impl InlineEdit {
    pub fn new(
        place: Place,
        catalog: Arc<Catalog>,
        range: Range<usize>,
        before: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = cx.new(|cx| {
            TextField::new("", cx)
                .with_placeholder("Change this statement: “only the last 90 days”…")
        });
        let events = cx.subscribe_in(&field, window, |edit, _, event: &FieldEvent, _, cx| {
            if matches!(event, FieldEvent::Submit) {
                edit.submit(cx);
            }
        });
        Self {
            field,
            range,
            before: before.into(),
            current: before.into(),
            place,
            catalog,
            reading: false,
            waits: None,
            stage: Stage::Asking,
            task: None,
            apply_when_ready: false,
            connection: None,
            was: Was::Unplanned,
            writes: false,
            effect: None,
            planning: None,
            _events: events,
        }
    }

    /// Plans each change shown on `connection`, to say what it does.
    #[must_use]
    pub fn with_connection(self, connection: Option<Connection>) -> Self {
        Self { connection, ..self }
    }

    /// Holds what is asked until `tables_read`, while `reading`.
    #[must_use]
    pub fn while_reading(self, reading: bool) -> Self {
        Self { reading, ..self }
    }

    /// The tables are here, or couldn't be read: what waited goes.
    pub fn tables_read(&mut self, catalog: Arc<Catalog>, cx: &mut Context<Self>) {
        self.catalog = catalog;
        self.reading = false;
        if let Some(instruction) = self.waits.take() {
            self.start(instruction, cx);
        }
    }

    /// Writes a new statement where there is none, or in the place of the
    /// words that ask for it.
    #[must_use]
    pub fn writing(self, cx: &mut Context<Self>) -> Self {
        self.field.update(cx, |field, _| {
            field.set_placeholder("Say what it should show: “refunds per month by reason”…");
        });
        Self {
            current: Box::default(),
            was: Was::Planned(None),
            writes: true,
            ..self
        }
    }

    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.read(cx).focus_handle(cx)
    }

    /// Asks for `instruction`, as if typed and ↵ pressed; with `apply`,
    /// applies what comes back, as ↵ again would. For development runs.
    pub fn ask(&mut self, instruction: &str, apply: bool, cx: &mut Context<Self>) {
        self.field
            .update(cx, |field, cx| field.set_text(instruction, cx));
        self.apply_when_ready = apply;
        self.start(instruction.into(), cx);
    }

    /// ↵: asks, or keeps what came back for the same words.
    fn submit(&mut self, cx: &mut Context<Self>) {
        let instruction: Box<str> = self.field.read(cx).text().trim().into();
        if instruction.is_empty() || matches!(self.stage, Stage::Working) {
            return;
        }
        if let Stage::Ready { asked, .. } = &self.stage
            && *asked == instruction
        {
            self.keep(cx);
            return;
        }
        self.start(instruction, cx);
    }

    fn keep(&self, cx: &mut Context<Self>) {
        if matches!(self.stage, Stage::Ready { .. }) {
            cx.emit(EditEvent::Keep);
        }
    }

    /// The change couldn't be shown: the statement changed meanwhile.
    pub fn stale(&mut self, cx: &mut Context<Self>) {
        self.stage = failed(
            "The statement changed while it was being rewritten",
            "Ask again.",
            None,
        );
        cx.notify();
    }

    /// Shows what came back in the editor.
    fn propose(&mut self, cx: &mut Context<Self>) {
        if let Stage::Ready { after, .. } = &self.stage {
            self.current = after.clone();
            cx.emit(EditEvent::Propose {
                range: self.range.clone(),
                // The editor checks the statement is still this.
                before: self.before.clone(),
                after: after.clone(),
            });
            self.plan(cx);
        }
    }

    /// Plans the statement before and the change, side by side: the
    /// planner only, in a savepoint of its own, so nothing runs. A
    /// statement that can't be planned (it failed, or isn't a query)
    /// just says nothing.
    fn plan(&mut self, cx: &Context<Self>) {
        self.effect = None;
        let Some(connection) = &self.connection else {
            return;
        };
        // The statement before is planned once.
        let known = self.was;
        let before = matches!(known, Was::Unplanned)
            .then(|| connection.explain(self.before.clone(), Explain::Plan));
        let after = connection.explain(self.current.clone(), Explain::Plan);
        self.planning = Some(cx.spawn(async move |this, cx| {
            let was = match before {
                Some(planning) => planning.await.ok().and_then(|plan| plan.reach()),
                None => match known {
                    Was::Planned(was) => was,
                    Was::Unplanned => None,
                },
            };
            let now = after.await;
            this.update(cx, |edit, cx| {
                edit.was = Was::Planned(was);
                edit.effect = now.ok().and_then(|now| Effect::of(was, &now));
                cx.notify();
            })
            // The bar closed meanwhile.
            .ok();
        }));
    }

    fn start(&mut self, instruction: Box<str>, cx: &mut Context<Self>) {
        self.stage = Stage::Working;
        if self.reading {
            self.waits = Some(instruction);
            cx.notify();
            return;
        }
        let rules = read_rules(&self.place, Arc::clone(&self.catalog), cx);
        let job = Job {
            place: self.place.clone(),
            catalog: Arc::clone(&self.catalog),
            // Words after a change refine it.
            before: self.current.clone(),
            writes: self.writes,
            instruction,
        };
        // A queue handle: what is written is tried on the planner.
        let tries = self.connection.clone().filter(|_| self.writes);
        self.task = Some(cx.spawn(async move |this, cx| {
            // Its own handle on the catalog.
            let whole = Arc::clone(&job.catalog);
            let rules = super::compared(rules.await, &job.place, whole, cx).await;
            let stage = match tries {
                Some(connection) => tried(job, rules, &connection, cx).await,
                None => rewrite(&job, rules, cx).await,
            };
            this.update(cx, |edit, cx| {
                edit.stage = stage;
                edit.task = None;
                edit.propose(cx);
                if edit.apply_when_ready {
                    edit.keep(cx);
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }
}

/// What one rewrite needs, owned by its task.
struct Job {
    place: Place,
    catalog: Arc<Catalog>,
    before: Box<str>,
    /// `before` is empty, or the model's own.
    writes: bool,
    instruction: Box<str>,
}

fn refusal(said: &str, fix: &str, settings: Option<Page>) -> (Trouble, Option<Page>) {
    (trouble(said, fix), settings)
}

fn failed(said: &str, fix: &str, settings: Option<Page>) -> Stage {
    Stage::Failed {
        trouble: trouble(said, fix),
        settings,
    }
}

/// What a rewrite is sent with, once the rules allow it.
struct Setup {
    model: Box<str>,
    vendor: &'static str,
    tools: Arc<[Tool]>,
    preamble: Arc<str>,
    rules: Rules,
}

/// Checks the rules allow a rewrite here, and builds what it is sent with.
/// An `Err` is why not, and whether Settings can put it right.
fn setup(job: &Job, rules: Option<Rules>) -> Result<Setup, (Trouble, Option<Page>)> {
    let Some(rules) = rules else {
        return Err(refusal(super::NO_RULES.0, super::NO_RULES.1, None));
    };
    let Some(model) = rules.model.clone() else {
        return Err(refusal(
            "No model writes SQL yet",
            "Set up AI in Settings: the same model edits SQL.",
            Some(super::unset::Unset::new(rules.keyless).page()),
        ));
    };
    if let Some(super::MonthLimit { limit, .. }) = rules.budget.filter(|budget| budget.reached(0.))
    {
        return Err(refusal(
            &format!("This month's limit of ${limit:.2} is reached"),
            "Raise or remove the limit in Settings › General to ask more this month.",
            Some(Page::General),
        ));
    }
    // Words the person just typed to it aren't their query's text.
    if !job.writes && !rules.privacy.query_text {
        return Err(refusal(
            "This connection never sends query text to the AI",
            "The statement is what it would edit. Allow query text in Settings › General.",
            Some(Page::Connection(None)),
        ));
    }
    let Some(vendor) = ai::vendor_of(&model) else {
        return Err(refusal(
            "Unknown provider",
            "Pick another model in Settings › General.",
            Some(Page::Pick),
        ));
    };
    let tools = sequelizer_context::tools(false)
        .iter()
        .map(|spec| Tool::new(spec.name, spec.description, spec.arguments))
        .collect::<Result<Arc<[Tool]>, _>>()
        .map_err(|error| refusal(&error.to_string(), "", None))?;
    let (about, knowledge) = super::known(&rules.knowledge);
    let brief = Brief {
        engine: &job.place.engine,
        database: &job.place.database,
        on: super::behind(job.place.connection.capabilities()),
        environment: job.place.environment.as_ref().map(|e| &*e.name),
        reads: None,
        looking_at: &[],
        about,
        knowledge: &knowledge,
        drafts_writes: false,
        unread: None,
    };
    let preamble = brief
        .edit_preamble(
            &job.catalog,
            &job.before,
            &job.instruction,
            Budget::default(),
        )
        .into();
    Ok(Setup {
        model,
        vendor,
        tools,
        preamble,
        rules,
    })
}

/// Asks the model for the rewritten statement, letting it look tables up.
async fn rewrite(job: &Job, rules: Option<Rules>, cx: &AsyncApp) -> Stage {
    let Setup {
        model,
        vendor,
        tools,
        preamble,
        rules,
    } = match setup(job, rules) {
        Ok(setup) => setup,
        Err((trouble, settings)) => return Stage::Failed { trouble, settings },
    };
    let connecting = cx.update(|cx| {
        ai::connect(
            cx.global::<Io>(),
            &model,
            Key::from_kept(rules.key),
            rules.address.clone(),
        )
    });
    let gateway = match connecting.await {
        Ok(gateway) => gateway,
        Err(trouble) => {
            let settings = super::settings_for(&trouble, &model).or(Some(Page::General));
            return Stage::Failed { trouble, settings };
        }
    };
    let mut conversation = Conversation::new();
    conversation.ask(&job.instruction);
    let mut spend = Spend::default();
    let mut text = None;
    for _ in 0..MAX_STEPS {
        let stepping = cx.update(|cx| {
            ai::step(
                cx.global::<Io>(),
                &gateway,
                vendor,
                conversation,
                (Arc::clone(&preamble), Arc::clone(&tools)),
                None,
            )
        });
        let (back, stepped) = stepping.await;
        let stepped = match stepped {
            Ok(stepped) => stepped,
            Err(trouble) => {
                let settings = super::settings_for(&trouble, &model);
                record_spend(model, spend, cx).await;
                return Stage::Failed { trouble, settings };
            }
        };
        spend = spend.plus(stepped.spend);
        let over = rules
            .budget
            .filter(|budget| budget.reached(spend.cost_usd.unwrap_or(0.)));
        if let (Some(over), false) = (over, stepped.calls.is_empty()) {
            record_spend(model, spend, cx).await;
            return failed(
                &format!(
                    "This month's limit of ${:.2} was reached during this change",
                    over.limit
                ),
                "It stopped before another step. Raise or remove the limit in Settings › General to go on.",
                Some(Page::General),
            );
        }
        let Some(back) = back else {
            break;
        };
        conversation = back;
        if stepped.calls.is_empty() {
            text = Some(stepped.text);
            break;
        }
        let answers: Vec<_> = stepped
            .calls
            .into_iter()
            .map(|call| {
                let outcome = look_up(&job.catalog, &call).map_or_else(
                    || Err("Only find_tables and describe_table are here.".to_owned()),
                    |(_, outcome)| outcome,
                );
                (call, outcome)
            })
            .collect();
        conversation.answer(answers);
    }
    record_spend(model.clone(), spend, cx).await;
    let Some(text) = text else {
        return failed(
            &format!("No answer after {MAX_STEPS} steps"),
            "Ask again, more narrowly, or name the tables it should use.",
            None,
        );
    };
    proposed(job, &text, spend, model)
}

/// What `rewrite` gives, tried on the planner first where it is a query:
/// one the server can't plan is put right once, with its own words for
/// why. Nothing runs.
async fn tried(job: Job, rules: Option<Rules>, connection: &Connection, cx: &AsyncApp) -> Stage {
    let stage = rewrite(&job, rules, cx).await;
    let Stage::Ready {
        asked,
        after,
        spend,
        ..
    } = &stage
    else {
        return stage;
    };
    let dialect = connection.capabilities().dialect;
    if changes_rows(dialect, after) || changes_structure(dialect, after) {
        return stage;
    }
    let planned = connection.explain(after.clone(), Explain::Plan).await;
    let Err(why) = planned else {
        return stage;
    };
    let again = Job {
        place: job.place.clone(),
        catalog: Arc::clone(&job.catalog),
        before: after.clone(),
        writes: true,
        instruction: format!(
            "{asked}\n\nThe server can't plan the statement: {why}\nPut it right."
        )
        .into(),
    };
    let rules = cx.update(|cx| read_rules(&again.place, Arc::clone(&again.catalog), cx));
    // Its own handle on the catalog.
    let whole = Arc::clone(&again.catalog);
    let rules = super::compared(rules.await, &again.place, whole, cx).await;
    match rewrite(&again, rules, cx).await {
        Stage::Ready {
            after,
            note,
            spend: more,
            model,
            ..
        } => Stage::Ready {
            // ↵ on the same words keeps it.
            asked: job.instruction,
            after,
            note,
            spend: spend.plus(more),
            model,
        },
        // The first, for the person to put right.
        _ => stage,
    }
}

/// `sql` changed as `instruction` asks, for whoever isn't editing it:
/// the model's SQL, or why there is none.
pub(in crate::shell) fn rewritten<V: 'static>(
    place: Place,
    catalog: Arc<Catalog>,
    sql: Box<str>,
    instruction: Box<str>,
    cx: &Context<V>,
) -> impl Future<Output = Result<Box<str>, String>> + use<V> {
    let rules = read_rules(&place, Arc::clone(&catalog), cx);
    let cx = cx.to_async();
    async move {
        let whole = Arc::clone(&catalog);
        let rules = super::compared(rules.await, &place, whole, &cx).await;
        let job = Job {
            place,
            catalog,
            before: sql,
            writes: false,
            instruction,
        };
        match rewrite(&job, rules, &cx).await {
            Stage::Ready { after, .. } => Ok(after),
            Stage::Failed { trouble, .. } => {
                Err(
                    format!("{}. {}", trouble.said.trim_end_matches('.'), trouble.fix)
                        .trim_end()
                        .to_owned(),
                )
            }
            Stage::Said(words) => Err(words.into()),
            Stage::Unchanged(_) | Stage::Asking | Stage::Working => {
                Err("The AI found no other way to write it.".to_owned())
            }
        }
    }
}

/// The model's reply as a change: its SQL block, and its words.
fn proposed(job: &Job, text: &str, spend: Spend, model: Box<str>) -> Stage {
    let parts = sequelizer_context::parts(text);
    let sql = parts.iter().find_map(|part| match part {
        Part::Sql(sql) => Some(*sql),
        Part::Text(_) | Part::Go(_) => None,
    });
    let note = parts
        .iter()
        .filter_map(|part| match part {
            Part::Text(words) => Some(words.trim()),
            Part::Sql(_) | Part::Go(_) => None,
        })
        .filter(|words| !words.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let Some(sql) = sql else {
        return if note.is_empty() {
            failed("No SQL came back", "", None)
        } else {
            Stage::Said(note.into())
        };
    };
    let sql = &*without_home(job.place.connection.capabilities().dialect, sql);
    if same_statement(&job.before, sql) {
        return Stage::Unchanged(note.into());
    }
    let after = keep_trailing(&job.before, sql);
    Stage::Ready {
        asked: job.instruction.clone(),
        after: after.into(),
        note: note.into(),
        spend,
        model,
    }
}

/// Whether `after` is `before` again, white space and a final semicolon
/// aside: a change that changes nothing isn't shown as one.
fn same_statement(before: &str, after: &str) -> bool {
    fn bare(sql: &str) -> &str {
        sql.trim().trim_end_matches(';').trim_end()
    }
    bare(before)
        .split_whitespace()
        .eq(bare(after).split_whitespace())
}

/// `after`, ending as `before` did: the white space after the statement
/// is the editor's, not the model's, and so is the semicolon: a statement
/// taken without one is usually followed by one in the editor.
fn keep_trailing(before: &str, after: &str) -> String {
    // A new statement keeps its own semicolon: it goes where nothing was.
    if before.trim().is_empty() {
        return after.trim().to_owned();
    }
    let kept = before.trim_end();
    let tail = before.get(kept.len()..).unwrap_or_default();
    let after = after.trim_end();
    let after = if kept.ends_with(';') {
        after
    } else {
        after.trim_end_matches(';').trim_end()
    };
    format!("{after}{tail}")
}

impl Render for InlineEdit {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        div()
            .key_context(CONTEXT)
            .on_action(cx.listener(|edit, _: &Keep, _, cx| edit.keep(cx)))
            .on_action(cx.listener(|_, _: &Discard, _, cx| cx.emit(EditEvent::Close)))
            .occlude()
            .size_full()
            .py(px(S1))
            .child(
                div()
                    .size_full()
                    .px(px(S2))
                    .py(px(S1))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(S1))
                    .rounded(px(RADIUS))
                    .border_1()
                    .border_color(rgb(palette.border))
                    .bg(rgb(palette.work))
                    .text_color(rgb(palette.work_text))
                    .body()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(S2))
                            .child(icon(Icon::Chat, ICON_SMALL, palette.muted))
                            .child(div().flex_1().min_w_0().child(self.field.clone())),
                    )
                    .child(self.status(palette, cx)),
            )
    }
}

impl InlineEdit {
    /// Before anything is asked: common changes, and what is sent.
    fn asking(&self, row: Div, quiet: Div, palette: &Palette, cx: &Context<Self>) -> Div {
        // Nothing to change yet where a new one is written.
        let common = if self.writes { &[][..] } else { &COMMON[..] };
        let sent = if self.writes {
            "Nothing runs. Sent: your words and the catalog."
        } else {
            "Nothing runs. Sent: the statement and the catalog."
        };
        row.children(common.iter().enumerate().map(|(at, words)| {
            Button::new(("edit-common", at), *words)
                .kind(Kind::Secondary)
                .small()
                .render(palette)
                .on_click(cx.listener(move |edit, _, _, cx| edit.ask(words, false, cx)))
        }))
        .child(quiet.child(sent))
        .child(hint("↵ ask · esc close", palette))
    }

    /// The bar's second line: what it does, how it is going, or what came
    /// back, with Keep and Undo.
    fn status(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let quiet = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .caption()
            .text_color(rgb(palette.muted));
        let row = div().h(px(22.)).flex().items_center().gap(px(S2));
        match &self.stage {
            Stage::Asking => self.asking(row, quiet, palette, cx),
            Stage::Working => row
                .child(quiet.child(if self.writes {
                    "Writing…"
                } else {
                    "Rewriting…"
                }))
                .child(hint("esc close", palette)),
            Stage::Failed { trouble, settings } => {
                let said = super::headline(trouble.cause).unwrap_or(&trouble.said);
                let words = if trouble.fix.is_empty() {
                    said.to_owned()
                } else {
                    format!("{said}. {}", trouble.fix)
                };
                // The whole of it, and the provider's own words, on hover:
                // the bar has one line.
                let whole = if super::headline(trouble.cause).is_some() {
                    format!("{words}\n{}", trouble.said)
                } else {
                    words.clone()
                };
                let page = *settings;
                row.child(icon(Icon::Alert, ICON_SMALL, palette.danger))
                    .child(
                        div()
                            .id("edit-trouble")
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .small()
                            .tooltip(tip(whole, None))
                            .child(words),
                    )
                    .children(page.map(|page| {
                        Button::new("edit-settings", super::settings_words(page))
                            .small()
                            .render(palette)
                            .on_click(move |_, _, cx| {
                                windows::show_settings(page, cx);
                            })
                    }))
            }
            Stage::Said(words) => said(words, row, palette),
            Stage::Unchanged(note) => row
                .child(quiet.child(if note.is_empty() {
                    "No change: the statement already does that. Say what should be different."
                        .to_owned()
                } else {
                    format!("No change: {note}")
                }))
                .child(hint("esc close", palette)),
            Stage::Ready {
                note, spend, model, ..
            } => row
                .child(quiet.child(if note.is_empty() {
                    source(spend, model)
                } else {
                    format!("{note} · {}", source(spend, model))
                }))
                .children(self.effect.map(|effect| {
                    let ink = if effect.costlier().is_some() {
                        palette.warning
                    } else {
                        palette.muted
                    };
                    div()
                        .flex_none()
                        .caption()
                        .tabular()
                        .text_color(rgb(ink))
                        .child(effect_words(&effect))
                }))
                .child(
                    Button::new("edit-undo", "Undo")
                        .kind(Kind::Quiet)
                        .keys("esc")
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(EditEvent::Close))),
                )
                .child(
                    Button::new("edit-keep", "Keep")
                        .kind(Kind::Secondary)
                        .keys("⌘↵")
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|edit, _, _, cx| edit.keep(cx))),
                ),
        }
    }
}

/// What the model asks back, or why it wrote nothing.
fn said(words: &str, row: Div, palette: &Palette) -> Div {
    row.child(
        div()
            .id("edit-said")
            .flex_1()
            .min_w_0()
            .truncate()
            .small()
            // The bar has one line; the whole of it on hover.
            .tooltip(tip(words.to_owned(), None))
            .child(words.to_owned()),
    )
    .child(hint("↵ ask again · esc close", palette))
}

/// Keys, quietly, at the end of the bar.
fn hint(keys: &'static str, palette: &Palette) -> Div {
    div()
        .flex_none()
        .caption()
        .text_color(rgb(palette.muted))
        .child(keys)
}

/// Where the change came from and what it cost.
/// What the plan says of the change, in a few words.
fn effect_words(effect: &Effect) -> String {
    // Estimates are whole numbers of rows and cost units.
    let round = |n: f64| crate::units::compact(crate::shell::plan::whole(n));
    let rows = round(effect.rows);
    let said = if effect.writes {
        format!("Plan: changes about {rows} rows")
    } else {
        format!("Plan: about {rows} rows · cost {}", round(effect.cost))
    };
    match (effect.costlier(), effect.was) {
        (Some(times), _) => format!("{said}, {times:.0}× before"),
        (None, Some((_, was))) if !effect.writes => format!("{said}, was {}", round(was)),
        _ => said,
    }
}

fn source(spend: &Spend, model: &str) -> String {
    let model = model.split_once('/').map_or(model, |(_, name)| name);
    let tokens = spend
        .input_tokens
        .unwrap_or(0)
        .saturating_add(spend.output_tokens.unwrap_or(0));
    let cost = spend
        .cost_usd
        .map_or_else(String::new, |cost| format!(" · ${cost:.3}"));
    format!("{model} · {} tokens{cost}", crate::units::compact(tokens))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plan_says_what_the_change_does() {
        let effect = |rows, cost, was, writes| Effect {
            rows,
            cost,
            was,
            writes,
        };
        assert_eq!(
            effect_words(&effect(4.0, 8_000.0, Some((4.0, 7_000.0)), false)),
            "Plan: about 4 rows · cost 8 k, was 7 k"
        );
        // Much costlier than before: said as how many times.
        assert_eq!(
            effect_words(&effect(4_000.0, 90_000.0, Some((10.0, 1_000.0)), false)),
            "Plan: about 4 k rows · cost 90 k, 90× before"
        );
        // A statement that failed before has nothing to compare with.
        assert_eq!(
            effect_words(&effect(10.0, 8.0, None, false)),
            "Plan: about 10 rows · cost 8"
        );
        assert_eq!(
            effect_words(&effect(120.0, 50.0, None, true)),
            "Plan: changes about 120 rows"
        );
    }

    #[test]
    fn the_editors_trailing_space_is_kept() {
        assert_eq!(
            keep_trailing("select 1;\n\n", "SELECT 1;\n"),
            "SELECT 1;\n\n"
        );
        assert_eq!(keep_trailing("select 1", "SELECT 2\n"), "SELECT 2");
        // The editor's semicolon follows the range: none added before it.
        assert_eq!(keep_trailing("select 1", "SELECT 2;\n"), "SELECT 2");
        assert_eq!(keep_trailing("select 1;", "SELECT 2;"), "SELECT 2;");
        // Where nothing was, the new statement keeps its own semicolon.
        assert_eq!(
            keep_trailing("", "SELECT count(*) FROM orders;\n"),
            "SELECT count(*) FROM orders;"
        );
    }

    #[test]
    fn a_reply_that_changes_nothing_is_told_apart() {
        assert!(same_statement(
            "select *\n  from orders;",
            "select * from orders"
        ));
        assert!(!same_statement(
            "select * from orders",
            "SELECT * FROM orders"
        ));
        assert!(!same_statement("", "select 1"));
    }
}
