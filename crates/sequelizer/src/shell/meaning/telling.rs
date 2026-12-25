//! "Tell it what's wrong or missing": the person's own words, worked into
//! what is known. The model says which tables they change and what they
//! change for the database; each table's facts then take them in, and
//! are kept as the person's.

use std::sync::Arc;

use gpui::{
    AsyncApp, Context, Div, Entity, Focusable as _, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Task, WeakEntity, Window, div, prelude::*, px, rgb,
};
use sequelizer_ai::Trouble;
use sequelizer_context::against::Objection;
use sequelizer_context::facts::{self, Facts, Whole};
use sequelizer_context::history::{Known, LineChange, Step, between};
use sequelizer_context::{Catalog, Name, Table};

use super::data::{self, Says};
use super::past::{change, undone_words};
use super::steps::{self, SAID};
use super::{CLOSED, Meaning, against, run};
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::local::Local;
use crate::shell::assistant::Assistant;
use crate::shell::assistant::draft::{self, DraftAsk};
use crate::shell::meaning::kept::Place;
use crate::theme::size::{ICON, PAGE, RADIUS_LARGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, icon, icon_button, popover_shadow};
use crate::units;

/// The card over the box: its width, how far up it sits, and the lines
/// it shows.
const CARD: f32 = 560.;
const ABOVE: f32 = 84.;
const SHOWN: usize = 5;
/// How tall the lines to check grow before they scroll.
const CHECKED: f32 = 320.;

/// The most tables one sentence changes.
const TABLES: usize = 3;

enum State {
    Idle,
    /// Held so closing the window ends it.
    Working {
        _task: Task<()>,
    },
    /// What it would change of the lines there are, to keep or leave.
    Check(Box<Worked>),
    /// What it changed, to look at and undo.
    Changed(Box<Step>),
    /// The rows speak against it, or some of it.
    Against(Box<Against>),
    Said(SharedString),
    Failed(SharedString),
}

/// What the rows speak against, waiting for the person.
struct Against {
    objections: Vec<Objection>,
    /// What History says if it is kept all the same.
    what: String,
    /// What else was said, kept.
    rest: Option<Step>,
}

/// A person's words worked out, nothing of them kept yet.
pub(in crate::shell) struct Worked {
    words: Box<str>,
    /// What they say of the database as a whole; `None` where they were
    /// about one table.
    whole: Option<Whole>,
    tables: Vec<Reworded>,
    /// What they would change of the database's text and its schemas'.
    lines: Vec<(Option<Name>, LineChange)>,
}

/// One table's facts with a person's words worked in.
struct Reworded {
    table: Table,
    draft: Arc<Facts>,
    lines: Vec<LineChange>,
    /// What the rows speak against: not among the lines.
    against: Vec<Objection>,
}

impl Worked {
    fn lines(&self) -> impl Iterator<Item = (Option<&Name>, &LineChange)> {
        let whole = self.lines.iter().map(|(name, line)| (name.as_ref(), line));
        let tables = self.tables.iter();
        whole.chain(tables.flat_map(|t| t.lines.iter().map(|line| (Some(&t.table.name), line))))
    }

    /// Whether it changes a line that is there, not only adds some.
    fn changes(&self) -> bool {
        self.lines().any(|(_, line)| line.before.is_some())
    }
}

/// What came of a person's words.
pub(in crate::shell) struct Heard {
    /// What was kept, as one step.
    pub step: Option<Step>,
    /// What wasn't, and why.
    pub against: Vec<Objection>,
}

/// What History says of a person's words.
pub(in crate::shell) fn said(words: &str) -> String {
    format!("{SAID}{words}")
}

pub(in crate::shell) struct Telling {
    owner: WeakEntity<Meaning>,
    /// The table it is said on, or the schema (a name with no table);
    /// `None` on the database's page.
    about: Option<Name>,
    field: Entity<TextField>,
    state: State,
    _events: Subscription,
}

impl Telling {
    pub(in crate::shell) fn new(
        owner: WeakEntity<Meaning>,
        about: Option<Name>,
        cx: &mut Context<Self>,
    ) -> Self {
        let schema = about.as_ref().filter(|name| name.table.is_empty());
        let asks = schema.map_or_else(
            || "Tell it what's wrong or missing, in your own words".to_owned(),
            |name| format!("Tell it something about {}", name.schema),
        );
        let field = cx.new(|cx| TextField::new("", cx).frameless().with_placeholder(asks));
        let events = cx.subscribe(&field, |view, _, event, cx| match event {
            FieldEvent::Submit => view.send(cx),
            FieldEvent::Changed => {
                // The next thing said: what the last changed is in History.
                let typed = !view.field.read(cx).text().is_empty();
                if typed && !matches!(view.state, State::Working { .. } | State::Check(_)) {
                    view.state = State::Idle;
                }
                cx.notify();
            }
        });
        Self {
            owner,
            about,
            field,
            state: State::Idle,
            _events: events,
        }
    }

    /// Says `words` as if typed and sent: `SEQUELIZER_DEV_MEANING_TABLE`.
    pub(super) fn say(&mut self, words: &str, cx: &mut Context<Self>) {
        self.field.update(cx, |field, cx| field.set_text(words, cx));
        self.send(cx);
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let words = self.field.read(cx).text().trim().to_owned();
        if words.is_empty() || matches!(self.state, State::Working { .. } | State::Check(_)) {
            return;
        }
        // A weak handle is a cheap reference.
        let owner = self.owner.clone();
        // The task's own copy.
        let about = self.about.clone();
        let task = cx.spawn(async move |view, cx| {
            let worked = match work_out(&owner, about, &words, cx).await {
                // What is there is changed only once it is seen.
                Ok(worked) if worked.changes() => Ok(State::Check(Box::new(worked))),
                Ok(worked) => keep(&owner, worked, cx).await.map(|h| after(h, &words)),
                Err(trouble) => Err(trouble),
            };
            view.update(cx, |view, cx| {
                view.state = match worked {
                    Ok(state) => {
                        view.field.update(cx, |field, cx| field.set_text("", cx));
                        state
                    }
                    // The words stay in the box, to send again.
                    Err(trouble) => failed(&trouble),
                };
                cx.notify();
            })
            .ok();
        });
        self.state = State::Working { _task: task };
        cx.notify();
    }

    /// Keeps what was worked out, once seen.
    fn keep_checked(&mut self, cx: &mut Context<Self>) {
        let State::Check(worked) = std::mem::replace(&mut self.state, State::Idle) else {
            return;
        };
        // A weak handle is a cheap reference.
        let owner = self.owner.clone();
        let task = cx.spawn(async move |view, cx| {
            // The words again, for what the rows speak against.
            let words = worked.words.clone();
            let kept = keep(&owner, *worked, cx).await;
            view.update(cx, |view, cx| {
                view.state = match kept {
                    Ok(heard) => after(heard, &words),
                    Err(trouble) => failed(&trouble),
                };
                cx.notify();
            })
            .ok();
        });
        self.state = State::Working { _task: task };
        cx.notify();
    }

    /// Lets what was worked out go: nothing of it was kept.
    fn drop_checked(&mut self, cx: &mut Context<Self>) {
        if matches!(self.state, State::Check(_)) {
            self.state = State::Said("Left as it was.".into());
            cx.notify();
        }
    }
}

/// What is shown once a person's words are kept.
fn after(Heard { step, against }: Heard, words: &str) -> State {
    match step {
        step if !against.is_empty() => State::Against(Box::new(Against {
            objections: against,
            what: said(words),
            rest: step,
        })),
        Some(step) => State::Changed(Box::new(step)),
        None => State::Idle,
    }
}

fn failed(trouble: &Trouble) -> State {
    State::Failed(format!("{}. {}", trouble.said, trouble.fix).into())
}

fn closed() -> Trouble {
    Trouble::new(CLOSED, "")
}

/// Works out what `words` change of what is known, keeping nothing.
async fn work_out(
    owner: &WeakEntity<Meaning>,
    about: Option<Name>,
    words: &str,
    cx: &mut AsyncApp,
) -> Result<Worked, Trouble> {
    // Said on a table, the words are about that table; on a schema, they
    // may be about any of its own.
    let note = match &about {
        Some(name) if name.table.is_empty() => format!("The schema {}: {words}", name.schema),
        Some(name) => format!("{name}: {words}"),
        None => words.to_owned(),
    };
    let about = about.filter(|name| !name.table.is_empty());
    let (assistant, place, catalog, preamble) = owner
        .read_with(cx, |meaning, _| {
            let known = meaning.known.as_ref()?;
            let catalog = Arc::clone(known.catalog.as_ref()?);
            let preamble = run::preamble(&meaning.place.database, known, &[], Some(&note));
            // The task's own copies.
            Some((
                meaning.assistant.clone(),
                meaning.place.clone(),
                catalog,
                preamble,
            ))
        })
        .ok()
        .flatten()
        .ok_or_else(closed)?;
    let question = "Work in what the person said, as YAML in the shape given, and nothing else.";
    let (text, _) = draft::write(&assistant, preamble, question, cx).await?;
    let whole = facts::read_whole(&text, &catalog)
        .map_err(|error| Trouble::new("The model's answer couldn't be read", error.to_string()))?;
    let others = whole
        .tables
        .iter()
        .filter(|name| Some(*name) != about.as_ref());
    // The facts are worked out after the answer is let go.
    let names: Vec<Name> = about.iter().chain(others).take(TABLES).cloned().collect();
    let says = Says::Person(words.into());
    // The store's job owns its copy of where, and gives the answer back.
    let asked_of = place.clone();
    let (whole, lines) = cx
        .update(|cx| {
            cx.global::<Local>().ask(move |store| {
                let lines = data::whole_changes(store, &asked_of, &whole, &says)?;
                Ok::<_, sequelizer_store::Error>((whole, lines))
            })
        })
        .await
        .ok_or_else(closed)?
        .map_err(|error| not_kept(&error))?;
    let mut tables = Vec::new();
    for name in names {
        tables.extend(reword(owner, (&assistant, &place), &catalog, &name, &note, cx).await?);
    }
    Ok(Worked {
        words: words.into(),
        whole: Some(whole),
        tables,
        lines,
    })
}

/// Works `words`, said in a conversation, into what is known: `about`'s
/// facts alone when the table is plain, one answer of the model's; else
/// as said on the database's page. What came of them, kept at once: the
/// answer they were said for waits.
pub(in crate::shell) async fn heard(
    owner: &WeakEntity<Meaning>,
    about: Option<Name>,
    words: &str,
    cx: &mut AsyncApp,
) -> Result<Heard, Trouble> {
    let Some(name) = about else {
        let worked = work_out(owner, None, words, cx).await?;
        return keep(owner, worked, cx).await;
    };
    let (assistant, place, catalog) = owner
        .read_with(cx, |meaning, _| {
            let catalog = Arc::clone(meaning.known.as_ref()?.catalog.as_ref()?);
            // The task's own copies.
            Some((meaning.assistant.clone(), meaning.place.clone(), catalog))
        })
        .ok()
        .flatten()
        .ok_or_else(closed)?;
    let note = format!("{name}: {words}");
    let one = reword(owner, (&assistant, &place), &catalog, &name, &note, cx).await?;
    let worked = Worked {
        words: words.into(),
        whole: None,
        tables: one.into_iter().collect(),
        lines: Vec::new(),
    };
    keep(owner, worked, cx).await
}

/// Works `note` into `name`'s facts, keeping nothing: what it changes,
/// and what the rows speak against. `None` for a table that isn't here.
async fn reword(
    owner: &WeakEntity<Meaning>,
    (assistant, place): (&WeakEntity<Assistant>, &Place),
    catalog: &Catalog,
    name: &Name,
    note: &str,
    cx: &mut AsyncApp,
) -> Result<Option<Reworded>, Trouble> {
    // The model's and the store's own copy.
    let Some(table) = catalog.get(name).cloned() else {
        return Ok(None);
    };
    let current = owner
        .read_with(cx, |meaning, _| meaning.known.as_ref()?.current(name))
        .ok()
        .flatten();
    let ask = DraftAsk {
        table: table.clone(),
        current,
        values: false,
        note: Some(note.into()),
        whole_table: None,
    };
    let draft = Arc::new(draft::describe(assistant, ask, cx).await?.facts);
    // The store's job owns its copies.
    let (at, about, worked) = (place.clone(), table.clone(), Arc::clone(&draft));
    let (before, after) = cx
        .update(|cx| {
            cx.global::<Local>()
                .ask(move |store| data::reworded(store, &at, &about, &worked))
        })
        .await
        .ok_or_else(closed)?
        .map_err(|error| not_kept(&error))?;
    let objections = against::check(owner, assistant, &table, (&before, &after), cx).await;
    let kept = sequelizer_context::against::kept(&before, &after, &against::held(&objections));
    Ok(Some(Reworded {
        table,
        draft,
        lines: between(&Known::Table(before), &Known::Table(kept)),
        against: objections,
    }))
}

fn not_kept(error: &sequelizer_store::Error) -> Trouble {
    Trouble::new("Not kept", error.to_string())
}

/// Keeps what a person's words change, as theirs, but for what the rows
/// speak against.
async fn keep(
    owner: &WeakEntity<Meaning>,
    worked: Worked,
    cx: &mut AsyncApp,
) -> Result<Heard, Trouble> {
    let place = owner
        // The store's job owns its copy of where.
        .read_with(cx, |meaning, _| meaning.place.clone())
        .map_err(|_| closed())?;
    let at = place.clone();
    let Worked {
        words,
        whole,
        tables,
        ..
    } = worked;
    // The step is looked for by these words after.
    let said = words.clone();
    let (changed, against) = cx
        .update(|cx| {
            cx.global::<Local>().ask(move |store| {
                let mut changed = match &whole {
                    Some(whole) => {
                        data::keep_whole(store, &at, whole, &Says::Person(words.clone()))?
                    }
                    None => false,
                };
                let mut against = Vec::new();
                for one in tables {
                    let held = against::held(&one.against);
                    let what = (&*words, &*held);
                    changed |= data::keep_reworded(store, &at, &one.table, &one.draft, what)?;
                    against.extend(one.against);
                }
                Ok::<_, sequelizer_store::Error>((changed, against))
            })
        })
        .await
        .ok_or_else(closed)?
        .map_err(|error| not_kept(&error))?;
    finish(owner, &place, (changed, against), &said, cx).await
}

/// What is known is read again, and the step `words` made is found.
async fn finish(
    owner: &WeakEntity<Meaning>,
    place: &Place,
    (changed, against): (bool, Vec<Objection>),
    words: &str,
    cx: &mut AsyncApp,
) -> Result<Heard, Trouble> {
    owner.update(cx, Meaning::changed).ok();
    let nothing = || {
        Trouble::new(
            "That changed nothing",
            "Name the table or the column it is about.",
        )
    };
    if !changed {
        return if against.is_empty() {
            Err(nothing())
        } else {
            Ok(Heard {
                step: None,
                against,
            })
        };
    }
    let what = said(words);
    // The store's job owns its copy of where.
    let place = place.clone();
    let read = cx
        .update(|cx| {
            cx.global::<Local>()
                .ask(move |store| steps::read(store, place.scope()))
        })
        .await
        .ok_or_else(closed)?
        .map_err(|error| Trouble::new("Not read back", error.to_string()))?;
    read.steps
        .into_iter()
        .find(|step| *step.what == *what)
        .map(|step| Heard {
            step: Some(step),
            against,
        })
        .ok_or_else(nothing)
}

impl Meaning {
    /// Takes `step` back: what that did, in a line.
    pub(in crate::shell) fn take_back(&self, step: Step, cx: &Context<Self>) -> Task<SharedString> {
        // The store's job owns its copy of where.
        let place = self.place.clone();
        let undoing = cx
            .global::<Local>()
            .ask(move |store| steps::undo(store, place.scope(), &step));
        cx.spawn(async move |meaning, cx| {
            let undone = undoing.await;
            meaning.update(cx, Self::changed).ok();
            match undone {
                Some(Ok(undone)) => undone_words(undone).into(),
                Some(Err(error)) => format!("Not undone: {error}").into(),
                None => CLOSED.into(),
            }
        })
    }
}

impl Telling {
    /// Puts `words` in the box, to go on from.
    pub(super) fn start(&mut self, words: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.state = match std::mem::replace(&mut self.state, State::Idle) {
            working @ State::Working { .. } => working,
            _ => State::Idle,
        };
        self.field.update(cx, |field, cx| field.set_text(words, cx));
        let focus = self.field.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Asks about what the rows speak against in a line just changed.
    pub(super) fn object(
        &mut self,
        objections: Vec<Objection>,
        what: String,
        cx: &mut Context<Self>,
    ) {
        self.state = State::Against(Box::new(Against {
            objections,
            what,
            rest: None,
        }));
        cx.notify();
    }

    /// "Leave it as it was": what else was said stays, to look at.
    fn leave(&mut self, cx: &mut Context<Self>) {
        self.state = match std::mem::replace(&mut self.state, State::Idle) {
            State::Against(against) => against
                .rest
                .map_or(State::Said("Left as it was.".into()), |step| {
                    State::Changed(Box::new(step))
                }),
            other => other,
        };
        cx.notify();
    }

    /// Keeps it all the same.
    fn keep_mine(&mut self, cx: &mut Context<Self>) {
        let State::Against(against) = std::mem::replace(&mut self.state, State::Idle) else {
            return;
        };
        let Against {
            objections, what, ..
        } = *against;
        let Ok(keeping) = self
            .owner
            .update(cx, |meaning, cx| meaning.keep_mine(objections, what, cx))
        else {
            return;
        };
        cx.spawn(async move |view, cx| {
            let kept = keeping.await;
            view.update(cx, |view, cx| {
                view.state = match kept {
                    Ok(said) => State::Said(said),
                    Err(why) => State::Failed(why),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.state = State::Idle;
        cx.notify();
    }

    /// Takes what it just changed back.
    fn undo(&mut self, cx: &mut Context<Self>) {
        let State::Changed(step) = std::mem::replace(&mut self.state, State::Idle) else {
            return;
        };
        let Ok(undoing) = self
            .owner
            .update(cx, |meaning, cx| meaning.take_back(*step, cx))
        else {
            return;
        };
        cx.spawn(async move |view, cx| {
            let said = undoing.await;
            view.update(cx, |view, cx| {
                view.state = State::Said(said);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// A card over the page, just above the box.
    fn over(palette: &Palette) -> Div {
        div()
            .absolute()
            .right(px(20.))
            .bottom(px(ABOVE))
            .w(px(CARD))
            .occlude()
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .shadow(popover_shadow(palette))
    }

    /// "The data says otherwise", with the figures.
    fn otherwise(&self, against: &Against, palette: &Palette, cx: &Context<Self>) -> Div {
        let alone = self
            .owner
            .read_with(cx, |meaning, _| meaning.alone_here())
            .ok()
            .flatten();
        Self::over(palette)
            .p(px(S4))
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(against::says_otherwise(&against.objections, palette))
            .children(against.rest.is_some().then(|| {
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("The rest of what you said is kept.")
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(S1))
                    .child(
                        Button::new("against-mine", against::mine_label(alone.as_deref()))
                            .kind(Kind::Quiet)
                            .render(palette)
                            .debug_selector(|| "against-mine".to_owned())
                            .on_click(cx.listener(|view, _, _, cx| view.keep_mine(cx))),
                    )
                    .child(
                        Button::new("against-leave", "Leave it as it was")
                            .kind(Kind::Primary)
                            .render(palette)
                            .debug_selector(|| "against-leave".to_owned())
                            .on_click(cx.listener(|view, _, _, cx| view.leave(cx))),
                    ),
            )
    }

    /// "2 changes to check": each line as it is and as it would be.
    fn check(worked: &Worked, palette: &Palette, cx: &Context<Self>) -> Div {
        let n = u64::try_from(worked.lines().count()).unwrap_or(u64::MAX);
        let objected = worked.tables.iter().any(|t| !t.against.is_empty());
        let rows = worked
            .lines()
            .map(|(about, line)| change(about, line, palette));
        Self::over(palette)
            .child(
                div()
                    .px(px(S4))
                    .py(px(S3))
                    .body()
                    .semibold()
                    .child(format!("{} to check", units::count(n, "change", "changes"))),
            )
            .child(
                div()
                    .id("meaning-check-lines")
                    .max_h(px(CHECKED))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(
                div()
                    .px(px(S3))
                    .py(px(S2))
                    .flex()
                    .items_center()
                    .gap(px(S1))
                    .border_t_1()
                    .border_color(rgb(palette.line))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pl(px(S1))
                            .small()
                            .text_color(rgb(palette.muted))
                            .when(objected, |d| {
                                d.child("The rows speak against some of it: you are asked next.")
                            }),
                    )
                    .child(
                        Button::new("meaning-check-leave", "Leave it as it was")
                            .kind(Kind::Quiet)
                            .render(palette)
                            .debug_selector(|| "meaning-check-leave".to_owned())
                            .on_click(cx.listener(|view, _, _, cx| view.drop_checked(cx))),
                    )
                    .child(
                        Button::new("meaning-check-keep", "Keep")
                            .kind(Kind::Primary)
                            .render(palette)
                            .debug_selector(|| "meaning-check-keep".to_owned())
                            .on_click(cx.listener(|view, _, _, cx| view.keep_checked(cx))),
                    ),
            )
    }

    /// "Changed in 3 places".
    fn changed(step: &Step, palette: &Palette, cx: &Context<Self>) -> Div {
        let n = u64::try_from(step.lines()).unwrap_or(u64::MAX);
        let rows = step
            .parts
            .iter()
            .flat_map(|part| part.lines.iter().map(|line| (part.about.as_ref(), line)))
            .take(SHOWN)
            .map(|(about, line)| change(about, line, palette));
        Self::over(palette)
            .child(
                div()
                    .pl(px(S4))
                    .pr(px(S2))
                    .py(px(S2))
                    .flex()
                    .items_center()
                    .gap(px(S1))
                    .child(
                        div()
                            .flex_1()
                            .body()
                            .semibold()
                            .child(format!("Changed in {}", units::count(n, "place", "places"))),
                    )
                    .child(
                        Button::new("meaning-told-undo", "Undo")
                            .kind(Kind::Quiet)
                            .render(palette)
                            .debug_selector(|| "meaning-told-undo".to_owned())
                            .on_click(cx.listener(|view, _, _, cx| view.undo(cx))),
                    )
                    .child(
                        icon_button("meaning-told-close", Icon::Close, palette.muted, palette)
                            .on_click(cx.listener(|view, _, _, cx| view.dismiss(cx))),
                    ),
            )
            .children(rows)
            .when(step.lines() > SHOWN, |d| {
                d.child(
                    div()
                        .px(px(S4))
                        .py(px(S2))
                        .small()
                        .text_color(rgb(palette.muted))
                        .child("The rest is in History."),
                )
            })
    }
}

impl Render for Telling {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let working = matches!(self.state, State::Working { .. });
        let empty = self.field.read(cx).text().trim().is_empty();
        let focused = self.field.read(cx).focus_handle(cx).is_focused(window);
        let (said, ink) = match &self.state {
            State::Idle | State::Check(_) | State::Changed(_) | State::Against(_) => {
                (SharedString::default(), palette.muted)
            }
            State::Working { .. } => ("Working it in…".into(), palette.muted),
            State::Said(said) => (said.clone(), palette.muted),
            State::Failed(why) => (why.clone(), palette.danger),
        };
        let changed = match &self.state {
            State::Check(worked) => Some(Self::check(worked, palette, cx)),
            State::Changed(step) => Some(Self::changed(step, palette, cx)),
            State::Against(against) => Some(self.otherwise(against, palette, cx)),
            _ => None,
        };
        div()
            .relative()
            .children(changed)
            .flex_none()
            .px(px(PAGE))
            .pt(px(S2))
            .pb(px(S2))
            .flex()
            .flex_col()
            .gap(px(S1))
            .child(
                div()
                    .h(px(44.))
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .pl(px(S3))
                    .pr(px(S2))
                    .rounded(px(RADIUS_LARGE))
                    .border_1()
                    .border_color(rgb(if focused {
                        palette.accent
                    } else {
                        palette.strong
                    }))
                    .bg(rgb(palette.work))
                    .child(icon(Icon::Sparkle, ICON, palette.accent))
                    // Entity handles are cheap references.
                    .child(
                        div()
                            .debug_selector(|| "meaning-telling".to_owned())
                            .flex_1()
                            .min_w_0()
                            .child(self.field.clone()),
                    )
                    .child(
                        icon_button(
                            "meaning-tell",
                            Icon::ArrowUp,
                            if empty || working {
                                palette.strong
                            } else {
                                palette.accent
                            },
                            palette,
                        )
                        .on_click(cx.listener(|view, _, _, cx| view.send(cx))),
                    ),
            )
            // Its line is always there, so saying something moves nothing.
            .child(
                div()
                    .h(px(S3 + S1))
                    .px(px(S3))
                    .caption()
                    .truncate()
                    .text_color(rgb(ink))
                    .child(said),
            )
    }
}
