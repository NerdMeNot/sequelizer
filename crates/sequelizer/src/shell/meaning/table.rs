//! A table's Meaning tab: what it is in a few sentences, then a line for
//! every column with how sure it is. Press a line's mark to see why it is
//! believed; press the line to change it. Below, the box to say what is
//! wrong or missing. It draws the window's one [`Meaning`]: nothing is
//! read twice, and nothing from the database.

use std::collections::BTreeSet;

use gpui::{
    AnyElement, Context, Div, Entity, EventEmitter, Focusable as _, IntoElement, KeyDownEvent,
    ParentElement, Render, SharedString, Styled, Subscription, Task, Window, anchored, deferred,
    div, prelude::*, px, rgb, rgba,
};
use sequelizer_context::facts::Facts;
use sequelizer_context::fits;
use sequelizer_context::meaning::{self, ColumnEdit, ColumnLine, Standing};
use sequelizer_context::{Catalog, Name, Table};

use super::data::{self, Known};
use super::differs::{Differs, DiffersEvent, Fits, tag};
use super::page::{MARK, card, column, standing};
use super::telling::Telling;
use super::{Meaning, Stage, against, renamed};
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::theme::size::{CARD_ROW, ICON_SMALL, RADIUS_LARGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, icon, icon_button, popover_shadow, segmented, tip};

/// The edit dialog, and the card that says why.
const DIALOG: f32 = 460.;
const WHY: f32 = 380.;

pub(in crate::shell) enum TableMeaningEvent {
    /// No model answers yet: where one is picked.
    ChooseModel,
    /// Every change to what is known, on the database's page.
    History,
    /// The SQL that puts it in the database, as comments.
    Comments(Name, meaning::Comments),
}

/// A column's line, being changed.
struct Editing {
    column: Box<str>,
    type_name: Box<str>,
    means: Entity<TextField>,
    points_to: Entity<TextField>,
    personal: bool,
    wrong: Option<SharedString>,
    /// Being held against the rows and kept; held so Cancel ends it.
    keeping: Option<Task<()>>,
    /// The first field takes the keyboard at the next draw.
    fresh: bool,
    _events: [Subscription; 2],
}

pub(in crate::shell) struct TableMeaning {
    owner: Entity<Meaning>,
    name: Name,
    telling: Entity<Telling>,
    why: Option<Box<str>>,
    editing: Option<Editing>,
    /// A line that differs here, being asked about.
    differs: Option<(Entity<Differs>, Subscription)>,
    /// The line to ask about once what is known is read.
    to_ask: Option<Box<str>>,
    /// The table being described; held so closing the tab ends it.
    describing: Option<Task<()>>,
    failed: Option<SharedString>,
    /// `SEQUELIZER_DEV_MEANING_TABLE`, until pressed once.
    dev: Option<String>,
    _seen: Subscription,
}

impl EventEmitter<TableMeaningEvent> for TableMeaning {}

impl TableMeaning {
    /// Whether it draws `owner`: then it is left as it is.
    pub(in crate::shell) fn draws(&self, owner: &Entity<Meaning>) -> bool {
        self.owner == *owner
    }

    pub(in crate::shell) fn new(
        owner: Entity<Meaning>,
        name: Name,
        cx: &mut Context<Self>,
    ) -> Self {
        let seen = cx.observe(&owner, |view: &mut Self, _, cx| {
            view.dev_press(cx);
            if let Some(line) = view.to_ask.take() {
                view.ask_differs(&line, cx);
            }
            cx.notify();
        });
        let weak = owner.downgrade();
        // The box's own copy of what it is about.
        let about = name.clone();
        let telling = cx.new(|cx| Telling::new(weak, Some(about), cx));
        let mut view = Self {
            owner,
            name,
            telling,
            why: None,
            editing: None,
            differs: None,
            to_ask: None,
            describing: None,
            failed: None,
            dev: std::env::var("SEQUELIZER_DEV_MEANING_TABLE").ok(),
            _seen: seen,
        };
        view.dev_press(cx);
        view
    }

    /// For development, never in normal use: `SEQUELIZER_DEV_MEANING_TABLE=
    /// why:<column>|edit:<column>|differs:<line>|say:<words>` shows why that
    /// column's line is believed, opens it to change, asks about a line that
    /// differs here (`unit:amount`), or says those words in the box
    /// (which calls the answers model), once what is known is read.
    fn dev_press(&mut self, cx: &mut Context<Self>) {
        let ready = self.owner.read(cx).known.as_ref();
        if ready.is_none_or(|known| known.catalog.is_none()) {
            return;
        }
        let Some(press) = self.dev.take() else {
            return;
        };
        match press.split_once(':') {
            Some(("why", column)) => self.show_why(Some(column), cx),
            Some(("edit", column)) => self.edit(column, cx),
            Some(("differs", line)) => self.ask_differs(line, cx),
            Some(("say", words)) => self
                .telling
                .update(cx, |telling, cx| telling.say(words, cx)),
            _ => {}
        }
    }

    /// What one row is, once it is known.
    pub(in crate::shell) fn row(&self, cx: &gpui::App) -> Option<String> {
        let facts = self.owner.read(cx).known.as_ref()?.facts.get(&self.name)?;
        Some(facts.row.as_ref()?.as_str().to_owned())
    }

    /// What is known of the table, once anything is.
    pub(in crate::shell) fn facts<'a>(&self, cx: &'a gpui::App) -> Option<&'a Facts> {
        self.owner.read(cx).known.as_ref()?.facts.get(&self.name)
    }

    /// The database's tables as last listed, once read.
    pub(in crate::shell) fn catalog<'a>(&self, cx: &'a gpui::App) -> Option<&'a Catalog> {
        self.owner.read(cx).known.as_ref()?.catalog.as_deref()
    }

    /// Whether AI is on for the window's connection.
    pub(in crate::shell) fn ai_on(&self, cx: &gpui::App) -> bool {
        self.owner.read(cx).ai_on(cx)
    }

    /// "Described once, for Staging and Production.": whose it is too,
    /// once it is described and there is another.
    pub(in crate::shell) fn shared(&self, cx: &gpui::App) -> Option<String> {
        let known = self.owner.read(cx).known.as_ref()?;
        known.facts.get(&self.name).filter(|f| !f.is_empty())?;
        let different = self.different(known);
        if different > 0 {
            let lines = known.facts.get(&self.name).map_or(0, |f| f.columns.len());
            let here = self.owner.read(cx).environment();
            return Some(format!(
                "On {here}: {} of {lines} lines in use, {different} {} different here.",
                lines.saturating_sub(different),
                if different == 1 { "is" } else { "are" },
            ));
        }
        let (last, others) = known.environments.split_last()?;
        (!others.is_empty())
            .then(|| format!("Described once, for {} and {last}.", others.join(", ")))
    }

    /// How many columns have a line that isn't used here.
    fn different(&self, known: &Known) -> usize {
        let Some(fit) = known.compared.fits.get(&self.name) else {
            return 0;
        };
        let open = fits::unsettled(&fit.differences, &fit.choices);
        let columns: BTreeSet<&str> = open.iter().map(|d| &*d.column).collect();
        columns.len()
    }

    /// Asks about `line`, which differs here; kept to ask once what is
    /// known is read, when the tab has only just opened.
    pub(in crate::shell) fn ask_differs(&mut self, line: &str, cx: &mut Context<Self>) {
        let owner = self.owner.read(cx);
        let Some(known) = owner.known.as_ref().filter(|k| k.catalog.is_some()) else {
            self.to_ask = Some(line.into());
            return;
        };
        let found = known.compared.fits.get(&self.name).and_then(|fit| {
            let difference = fit.differences.iter().find(|d| *d.key == *line)?;
            Some((difference, fit.choices.get(line)))
        });
        // Its statistics are still being read: asked once they are in.
        let compared = &known.compared;
        let read = compared
            .here
            .is_some_and(|id| compared.stats.contains_key(&id));
        if found.is_none() && !read {
            self.to_ask = Some(line.into());
            return;
        }
        // Settled or gone since: the page shows what it is now.
        let (Some(found), Some(facts)) = (found, known.facts.get(&self.name)) else {
            return;
        };
        let here = owner.environment();
        let focus = cx.focus_handle();
        let dialog = Differs::new(known, facts, found, &here, focus);
        let dialog = cx.new(|_| dialog);
        let events = cx.subscribe(&dialog, |view, _, event, cx| {
            if let DiffersEvent::Kept(line, choice) = event {
                // The store's job owns what was said.
                let choice = Clone::clone(choice);
                view.owner
                    .update(cx, |owner, cx| owner.choose(&view.name, line, choice, cx));
            }
            view.differs = None;
            cx.notify();
        });
        self.why = None;
        self.editing = None;
        self.differs = Some((dialog, events));
        cx.notify();
    }

    fn describe(&mut self, cx: &mut Context<Self>) {
        if self.describing.is_some() {
            return;
        }
        let writing = self
            .owner
            .update(cx, |owner, cx| owner.describe_one(&self.name, cx));
        self.failed = None;
        self.describing = Some(cx.spawn(async move |view, cx| {
            let written = writing.await;
            view.update(cx, |view, cx| {
                view.describing = None;
                view.failed = written
                    .err()
                    .map(|trouble| format!("{}. {}", trouble.said, trouble.fix).into());
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn show_why(&mut self, column: Option<&str>, cx: &mut Context<Self>) {
        self.why = column
            .filter(|c| self.why.as_deref() != Some(c))
            .map(Into::into);
        cx.notify();
    }

    /// "It's wrong": the box, starting with the column.
    fn wrong(&mut self, column: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.why = None;
        self.telling.update(cx, |telling, cx| {
            telling.start(&format!("{column} is "), window, cx);
        });
        cx.notify();
    }

    /// Asks what `value` of `column` means: in the box, or on the
    /// column's own line while no model answers.
    pub(in crate::shell) fn ask_value(
        &mut self,
        (column, value): (&str, &str),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.owner.read(cx).can_describe(cx) {
            self.telling.update(cx, |telling, cx| {
                telling.start(&format!("{column} {value} is "), window, cx);
            });
        } else {
            self.edit(column, cx);
        }
        cx.notify();
    }

    fn edit(&mut self, column: &str, cx: &mut Context<Self>) {
        let empty = Facts::default();
        let owner = self.owner.read(cx);
        let Some(known) = &owner.known else { return };
        let Some(table) = known.catalog.as_ref().and_then(|c| c.get(&self.name)) else {
            return;
        };
        let facts = known.facts.get(&self.name).unwrap_or(&empty);
        let now = ColumnEdit::of(table, facts, column);
        let type_name = table
            .columns
            .iter()
            .find(|c| *c.name == *column)
            .map_or_default(|c| c.type_name.clone());
        let mut field = |text: &str, hint: &'static str, mono: bool| {
            let field = cx.new(|cx| {
                let field = TextField::new(text, cx).with_placeholder(hint);
                if mono { field.mono() } else { field }
            });
            let events = cx.subscribe(&field, |view: &mut Self, _, event, cx| match event {
                FieldEvent::Submit => view.keep(cx),
                FieldEvent::Changed => {
                    if let Some(editing) = &mut view.editing {
                        editing.wrong = None;
                    }
                    cx.notify();
                }
            });
            (field, events)
        };
        let (means, first) = field(&now.means, "In a few words", false);
        let (points_to, second) = field(&now.points_to, "schema.table.column", true);
        self.why = None;
        self.editing = Some(Editing {
            column: column.into(),
            type_name,
            means,
            points_to,
            personal: now.personal,
            wrong: None,
            keeping: None,
            fresh: true,
            _events: [first, second],
        });
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.editing = None;
        cx.notify();
    }

    /// Keeps the line as typed, as the person's, but for what the rows
    /// speak against, which is asked about.
    fn keep(&mut self, cx: &mut Context<Self>) {
        let owner = self.owner.downgrade();
        let Some(editing) = self.editing.as_mut().filter(|e| e.keeping.is_none()) else {
            return;
        };
        let edit = ColumnEdit {
            means: editing.means.read(cx).text().to_owned(),
            points_to: editing.points_to.read(cx).text().to_owned(),
            personal: editing.personal,
        };
        // The task's own copies.
        let (name, column) = (self.name.clone(), editing.column.clone());
        editing.keeping = Some(cx.spawn(async move |view, cx| {
            let what = against::edited(&column);
            let kept = against::keep_edit(&owner, name, column, edit, cx).await;
            view.update(cx, |view, cx| {
                match (kept, &mut view.editing) {
                    (Err(wrong), Some(editing)) => {
                        editing.wrong = Some(wrong);
                        editing.keeping = None;
                    }
                    (Ok(objections), _) => {
                        view.editing = None;
                        if !objections.is_empty() {
                            view.telling
                                .update(cx, |telling, cx| telling.object(objections, what, cx));
                        }
                    }
                    (Err(_), None) => {}
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Same thing, or Different things.
    pub(super) fn settle_renamed(
        &self,
        likely: &sequelizer_context::renamed::Likely,
        same: bool,
        cx: &mut Context<Self>,
    ) {
        // The store's job owns it.
        let likely = likely.clone();
        self.owner.update(cx, |owner, cx| {
            owner.settle_renamed(&self.name, likely, same, cx);
        });
    }

    /// Lets go of what was said of a column the table doesn't have here.
    fn remove(&self, column: &str, cx: &mut Context<Self>) {
        let (name, column) = (self.name.clone(), Box::<str>::from(column));
        self.owner.update(cx, |owner, cx| {
            owner.keep(
                move |store, place| data::drop_column(store, place, &name, &column),
                |owner, (), cx| owner.changed(cx),
                cx,
            );
        });
    }

    // ---- Drawing ----

    /// What the table is, and what can be done about it.
    fn top(
        &self,
        known: &Known,
        table: &Table,
        busy: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let facts = known.facts.get(&self.name).filter(|f| !f.is_empty());
        let prose = facts.map(meaning::prose).filter(|p| !p.is_empty());
        let words = match (&prose, &table.comment, known.prose.get(&self.name)) {
            (Some(prose), ..) => div().lead().child(prose.clone()),
            (None, _, Some(notes)) => div().prose().child(notes.trim().to_owned()),
            (None, Some(comment), None) => div().lead().child(comment.to_string()),
            (None, None, None) if facts.is_none() => div()
                .body()
                .text_color(rgb(palette.muted))
                .child("Nothing is known about this table yet."),
            _ => div(),
        };
        let does = if busy {
            "Describing…"
        } else if facts.is_some() {
            "Describe again"
        } else {
            "Describe it"
        };
        let reads = if known.values.is_ok() {
            "Sends its names, how your queries use it and a few values. Changes nothing in the database"
        } else {
            "Sends its names and how your queries use it, no rows. Changes nothing in the database"
        };
        let describe = Button::new("table-describe", does)
            .icon(Icon::Sparkle)
            .disabled(busy)
            .render(palette)
            .debug_selector(|| "table-describe".to_owned())
            .tooltip(tip(reads, None));
        let describe = if known.model.is_some() {
            describe.on_click(cx.listener(|view, _, _, cx| view.describe(cx)))
        } else {
            describe.on_click(cx.listener(|_, _, _, cx| cx.emit(TableMeaningEvent::ChooseModel)))
        };
        div()
            .flex_none()
            .flex()
            .items_start()
            .gap(px(S4))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(words)
                    .children(self.failed.clone().map(|failed| {
                        div()
                            .pt(px(S1))
                            .body()
                            .text_color(rgb(palette.danger))
                            .child(failed)
                    })),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap(px(S1))
                    .children(self.differs_button(known, palette, cx))
                    .when(known.past, |d| {
                        d.child(
                            Button::new("table-history", "History")
                                .icon(Icon::History)
                                .kind(Kind::Quiet)
                                .render(palette)
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(TableMeaningEvent::History);
                                })),
                        )
                    })
                    .children(self.comments_button(known, table, palette, cx))
                    .children(self.owner.read(cx).ai_on(cx).then_some(describe)),
            )
    }

    /// "Put it in the database", while something is known that the table's
    /// own comments don't say; what isn't used here isn't written here.
    fn comments_button(
        &self,
        known: &Known,
        table: &Table,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let facts = known.facts.get(&self.name)?;
        let comments = match known.compared.fits.get(&self.name) {
            Some(fit) => {
                let here = self.owner.read(cx).environment();
                let used = fits::in_use(facts, &fit.differences, &fit.choices, &here);
                meaning::comments(table, &used)
            }
            None => meaning::comments(table, facts),
        };
        if comments.is_empty() {
            return None;
        }
        Some(
            Button::new("table-comments", "Put it in the database")
                .icon(Icon::Code)
                .render(palette)
                .debug_selector(|| "table-comments".to_owned())
                .tooltip(tip(
                    "Opens the SQL that writes it as comments, for you to run",
                    None,
                ))
                .on_click(cx.listener(move |view, _, _, cx| {
                    // The tab's own copies.
                    let event = TableMeaningEvent::Comments(view.name.clone(), comments.clone());
                    cx.emit(event);
                })),
        )
    }

    /// "Different here", while a line isn't settled: asks about the first.
    fn differs_button(
        &self,
        known: &Known,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let open = known.compared.fits.get(&self.name)?.open()?;
        // The click's own copy.
        let line = open.key.clone();
        Some(
            Button::new("table-differs", "Different here")
                .icon(Icon::Scales)
                .render(palette)
                .debug_selector(|| "table-differs".to_owned())
                .on_click(cx.listener(move |view, _, _, cx| view.ask_differs(&line, cx))),
        )
    }

    fn line(
        &self,
        at: usize,
        line: &ColumnLine,
        (why, fits, elsewhere): (Option<Vec<String>>, &Fits, Option<&str>),
        palette: &Palette,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        // The events' own copies of the name.
        let (edited, asked) = (line.column.clone(), line.column.clone());
        let asks: Option<Box<str>> = fits.asks().map(Into::into);
        let own = matches!(fits, Fits::Own { .. });
        let marked = asks.is_some() || own || line.standing != Standing::Nothing;
        let mark = fits
            .mark(palette)
            .unwrap_or_else(|| standing(line.standing, palette));
        column(line, fits.note(), palette)
            .when(at == 0, Styled::border_t_0)
            .id(("meaning-column", at))
            .debug_selector(move || format!("meaning-column-{at}"))
            .cursor_pointer()
            .hover(|d| d.bg(rgb(palette.hover)))
            .on_click(cx.listener(move |view, _, _, cx| view.edit(&edited, cx)))
            .children(elsewhere.map(|called| renamed::elsewhere(called, palette)))
            .when(matches!(fits, Fits::Not { .. }), |d| d.child(tag(palette)))
            .child(
                div()
                    .id(("meaning-mark", at))
                    .debug_selector(move || format!("meaning-mark-{at}"))
                    .relative()
                    .w(px(MARK))
                    .flex_none()
                    .when(marked, |d| {
                        d.child(mark)
                            .hover(|d| d.opacity(0.7))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                cx.stop_propagation();
                                match &asks {
                                    Some(line) => view.ask_differs(line, cx),
                                    None => view.show_why(Some(&asked), cx),
                                }
                            }))
                    })
                    .children(why.map(|why| self.why_card(line, why, fits, palette, cx))),
            )
    }

    /// Why a line is believed, over the page.
    fn why_card(
        &self,
        line: &ColumnLine,
        why: Vec<String>,
        fits: &Fits,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let column = line.column.clone();
        // Said for here alone: the click's own copy of its line.
        let own = match fits {
            Fits::Own { key, .. } => Some(key.clone()),
            _ => None,
        };
        let standing = if own.is_some() {
            "You, for here"
        } else {
            line.standing.words()
        };
        let reasons = if own.is_some() {
            let here = self.owner.read(cx).environment();
            vec![format!(
                "You said so for {here} alone. The other environments go on using the shared line."
            )]
        } else if why.is_empty() {
            let said = match line.standing {
                Standing::Comment => "It is the comment on the column in the database.",
                _ => "The AI worked it out from the names.",
            };
            vec![said.to_owned()]
        } else {
            why
        };
        let owner = self.owner.read(cx);
        let tells = owner.known.as_ref().is_some_and(|k| k.model.is_some()) && owner.ai_on(cx);
        let card = card(palette)
            .id("meaning-why")
            .occlude()
            .w(px(WHY))
            .shadow(popover_shadow(palette))
            .on_mouse_down_out(cx.listener(|view, _, _, cx| view.show_why(None, cx)))
            .on_click(|_, _, cx| cx.stop_propagation())
            .cursor_default()
            .child(
                div()
                    .h(px(CARD_ROW + S1))
                    .px(px(S4))
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(div().mono().child(line.column.to_string()))
                    .child(div().small().text_color(rgb(palette.muted)).child(standing)),
            )
            .child(
                div()
                    .px(px(S4))
                    .pb(px(S3))
                    .flex()
                    .flex_col()
                    .gap(px(S2))
                    .children(reasons.into_iter().map(|reason| {
                        div()
                            .flex()
                            .gap(px(S2))
                            .child(div().pt(px(3.)).flex_none().child(icon(
                                Icon::Check,
                                ICON_SMALL,
                                palette.ok,
                            )))
                            .child(div().flex_1().min_w_0().body().child(reason))
                    })),
            )
            .children(own.map(|key| Self::take_back_row(key, palette, cx)))
            .when(tells && !matches!(fits, Fits::Own { .. }), |d| {
                d.child(
                    div()
                        .px(px(S3))
                        .py(px(S2))
                        .border_t_1()
                        .border_color(rgb(palette.line))
                        .flex()
                        .child(
                            Button::new("meaning-wrong", "It's wrong")
                                .render(palette)
                                .debug_selector(|| "meaning-wrong".to_owned())
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    cx.stop_propagation();
                                    view.wrong(&column, window, cx);
                                })),
                        ),
                )
            });
        let over = deferred(
            anchored()
                .anchor(gpui::Anchor::TopRight)
                .snap_to_window()
                .child(div().pt(px(S1)).child(card)),
        )
        .with_priority(1);
        // Under the mark, its right edge with the mark's.
        div()
            .absolute()
            .right_0()
            .bottom_0()
            .child(over)
            .into_any_element()
    }

    /// Lets go of what was said for this environment alone.
    fn take_back_row(key: Box<str>, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .px(px(S3))
            .py(px(S2))
            .border_t_1()
            .border_color(rgb(palette.line))
            .flex()
            .child(
                Button::new("meaning-take-back", "Take it back")
                    .render(palette)
                    .debug_selector(|| "meaning-take-back".to_owned())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        cx.stop_propagation();
                        view.why = None;
                        view.owner
                            .update(cx, |owner, cx| owner.take_back_here(&view.name, &key, cx));
                        cx.notify();
                    })),
            )
    }

    /// What is known of columns that aren't on this environment.
    fn not_here(
        &self,
        table: &Table,
        facts: &Facts,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let gone = meaning::not_here(table, facts);
        if gone.is_empty() {
            return None;
        }
        let place = self.owner.read(cx).environment();
        let rows = gone.into_iter().enumerate().map(|(at, (column, means))| {
            let removed = Box::<str>::from(column);
            div()
                .px(px(S4))
                .py(px(S2))
                .flex()
                .items_center()
                .gap(px(S3))
                .border_t_1()
                .border_color(rgb(palette.line))
                .text_color(rgb(palette.muted))
                .child(
                    div()
                        .w(px(super::page::NAME))
                        .flex_none()
                        .mono()
                        .truncate()
                        .child(column.to_owned()),
                )
                .child(div().flex_1().min_w_0().body().child(means.to_owned()))
                .child(
                    Button::new(("meaning-remove", at), "Remove")
                        .kind(Kind::Quiet)
                        .render(palette)
                        .on_click(cx.listener(move |view, _, _, cx| view.remove(&removed, cx))),
                )
        });
        Some(
            card(palette)
                .child(
                    div()
                        .h(px(CARD_ROW + S1))
                        .px(px(S4))
                        .flex()
                        .items_center()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child(format!("Known, but not on {place}")),
                )
                .children(rows),
        )
    }

    fn dialog(editing: &Editing, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let head = div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(div().mono().child(editing.column.to_string()))
            .child(
                div()
                    .flex_1()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(editing.type_name.to_string()),
            )
            .child(
                icon_button("meaning-edit-close", Icon::Close, palette.muted, palette)
                    .on_click(cx.listener(|view, _, _, cx| view.cancel(cx))),
            );
        let foot = div()
            .flex()
            .items_center()
            .gap(px(S1))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .small()
                    .text_color(rgb(palette.danger))
                    .children(editing.wrong.clone()),
            )
            .child(
                Button::new("meaning-edit-cancel", "Cancel")
                    .kind(Kind::Quiet)
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| view.cancel(cx))),
            )
            .child(
                Button::new("meaning-edit-keep", "Keep")
                    .kind(Kind::Primary)
                    .disabled(editing.keeping.is_some())
                    .render(palette)
                    .debug_selector(|| "meaning-edit-keep".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.keep(cx))),
            );
        let form = div()
            .id("meaning-edit")
            .occlude()
            .w(px(DIALOG))
            .p(px(20.))
            .flex()
            .flex_col()
            .gap(px(S3))
            .rounded(px(RADIUS_LARGE))
            .bg(rgb(palette.work))
            .shadow(popover_shadow(palette))
            .child(head)
            .child(labelled("It means", &editing.means))
            .child(labelled("Points to", &editing.points_to))
            .child(personal(editing.personal, palette, cx))
            .child(foot);
        div()
            .id("meaning-edit-behind")
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(palette.shadow))
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    view.cancel(cx);
                }
            }))
            .child(form)
            .into_any_element()
    }
}

fn labelled(label: &'static str, field: &Entity<TextField>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(S1))
        .child(div().small().medium().child(label))
        // Entity handles are cheap references.
        .child(Entity::clone(field))
}

/// Whether the column is about a person.
fn personal(on: bool, palette: &Palette, cx: &Context<TableMeaning>) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .child(
            div().child(div().small().medium().child("Personal")).child(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("Kept from the AI where AI privacy withholds it"),
            ),
        )
        .child(segmented(
            palette,
            "meaning-personal",
            [(true, "On", None), (false, "Off", None)],
            on,
            cx,
            |view: &mut TableMeaning, personal, _, cx| {
                if let Some(editing) = &mut view.editing {
                    editing.personal = personal;
                    cx.notify();
                }
            },
        ))
}

fn note(words: String, palette: &Palette) -> Div {
    div().body().text_color(rgb(palette.muted)).child(words)
}

impl Render for TableMeaning {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        if let Some(editing) = self.editing.as_mut().filter(|e| e.fresh) {
            editing.fresh = false;
            let focus = editing.means.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        let empty = Facts::default();
        let owner = self.owner.read(cx);
        let running = owner.stage() == Stage::Running;
        let busy = running || self.describing.is_some();
        let page = div()
            .id("table-meaning")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(20.))
            .py(px(S4))
            .flex()
            .flex_col()
            .gap(px(14.));
        let here = owner
            .known
            .as_ref()
            .and_then(|known| Some((known, known.catalog.as_ref()?)));
        let page = match here.map(|(known, catalog)| (known, catalog.get(&self.name))) {
            None => page.child(note(
                owner
                    .failed
                    .as_ref()
                    .map_or_else(|| "Reading what is known…".to_owned(), ToString::to_string),
                palette,
            )),
            Some((_, None)) => page.child(note(
                format!(
                    "{} isn't in the list read last. Refresh the explorer to see it here.",
                    self.name
                ),
                palette,
            )),
            Some((known, Some(table))) => {
                let facts = known.facts.get(&self.name).unwrap_or(&empty);
                let lines = meaning::every_column(table, facts, &known.ledger);
                let here_name = owner.environment();
                let mut compared = false;
                let rows = lines.iter().enumerate().map(|(at, line)| {
                    let why = (self.why.as_deref() == Some(&*line.column))
                        .then(|| meaning::why(table, facts, &known.ledger, &line.column));
                    let fits = Fits::of(known, &self.name, &line.column, &here_name);
                    compared |= !matches!(fits, Fits::AsWritten | Fits::Own { .. });
                    let elsewhere = known.renames.elsewhere(&self.name, &line.column);
                    self.line(at, line, (why, &fits, elsewhere), palette, cx)
                });
                let rows: Vec<_> = rows.collect();
                let asked = known.renames.first(&self.name);
                page.child(self.top(known, table, busy, palette, cx))
                    .children(asked.map(|asked| renamed::question(asked, palette, cx)))
                    .child(card(palette).children(rows))
                    .children(self.not_here(table, facts, palette, cx))
                    .when(!owner.ai_on(cx), |d| {
                        d.child(div().small().text_color(rgb(palette.muted)).child(
                            "Press a line to write it. Comments your team adds to the database show here too.",
                        ))
                    })
                    .when(compared, |d| {
                        d.child(div().small().text_color(rgb(palette.muted)).child(format!(
                            "Each line is compared with {here_name}'s own statistics, on this Mac. No table is read, nothing goes to AI."
                        )))
                    })
            }
        };
        let tells = owner.known.as_ref().is_some_and(|k| k.model.is_some()) && owner.ai_on(cx);
        let editing = self
            .editing
            .as_ref()
            .map(|editing| Self::dialog(editing, palette, cx));
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            // The database's own page's ground.
            .bg(rgb(palette.page))
            .child(page)
            // Entity handles are cheap references.
            .when(tells, |d| d.child(self.telling.clone()))
            .children(editing)
            // Entity handles are cheap references.
            .children(self.differs.as_ref().map(|(dialog, _)| dialog.clone()))
    }
}
