//! The filters over a table's Data: a chip for each, "+ Filter", and the
//! list that makes or changes one: a column found, then its values. The server reads the rows
//! through the filters; while one is being written, the server's plan for
//! it is asked once typing pauses, so a slow or unreadable one is said
//! before it is applied, and the column's commonest values come from its statistics.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, Context, ElementId, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    KeyBinding, ParentElement, Render, SharedString, Styled, Subscription, Task, Window, actions,
    anchored, deferred, div, prelude::*, px, rgb,
};
use sequelizer_engine::filter::{Family, Filter, Test, TestKind, Unit};

use crate::assets::Icon;
use crate::db::{Connection, RowsPlan, TableSource};
use crate::field::{FieldEvent, TextField};
use crate::theme::size::{
    CONTROL, DATA_BAR, HAIR, PAGE, RADIUS, RADIUS_LARGE, RADIUS_SMALL, S1, S2, S3,
};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, backdrop, icon, popover_shadow};
use crate::units;

mod words;

use words::{Asked, Held};

actions!(filter_bar, [Close]);

const CONTEXT: &str = "FilterBar";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Close, Some("FilterBar > TextField")),
        KeyBinding::new("escape", Close, Some(CONTEXT)),
    ]);
}

/// How long typing must pause before the server is asked for a plan.
const PAUSE: Duration = Duration::from_millis(300);
/// A table at least this big gets a warning when no index helps a filter.
const BIG: u64 = 100_000;
/// The list's width, and how tall its columns grow before they scroll.
pub(super) const EDITOR: f32 = 264.;
pub(super) const LIST: f32 = 336.;
/// Every row's height, and the room before its words: an icon's, or a
/// tick's, so all the words share one edge.
const ROW: f32 = 28.;
pub(super) const FIND: f32 = 36.;
const MARK: f32 = 14.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterEvent {
    /// The filters changed: read the rows again.
    Changed,
    /// What is typed is to be read as filters.
    Ask,
    /// What is typed is a question for a conversation.
    Converse,
}

/// The server's plan for the filters.
#[derive(Debug, Clone)]
enum Planned {
    Asking,
    Ready {
        plan: RowsPlan,
    },
    /// The server refused the filters as written (a value that isn't of
    /// the column's type, say): its words.
    Refused(SharedString),
}

/// A filter being made or changed.
struct Draft {
    /// The filter it replaces, by place; a new one otherwise.
    editing: Option<usize>,
    /// Finds a column by its name.
    find: Entity<TextField>,
    /// The column picked, by place; none yet for a new one.
    column: Option<usize>,
    kind: TestKind,
    field: Entity<TextField>,
    unit: Unit,
    /// For "is": the values chosen, in the order they were.
    chosen: Vec<Box<str>>,
    /// The column's commonest values and their shares, once read.
    common: Option<Vec<(Box<str>, f32)>>,
    plan: Option<Planned>,
    /// The tests are listed, to pick another.
    testing: bool,
    /// What is typed, asked about as words.
    asked: Option<Asked>,
    /// Said over the column's values: which the person is to pick.
    note: Option<SharedString>,
    _field_events: [Subscription; 2],
    reading_common: Option<Task<()>>,
}

pub struct FilterBar {
    focus: FocusHandle,
    /// The table's columns, name and type, as its details list them.
    columns: Vec<(Box<str>, Box<str>)>,
    filters: Vec<Filter>,
    draft: Option<Draft>,
    /// Where plans and statistics are read; none in tests.
    connection: Option<Connection>,
    /// The table read by key, without filters: plans are asked of it.
    table: Option<Arc<TableSource>>,
    /// The estimate for the filters applied, shown at the bar's end.
    applied: Option<Planned>,
    /// How many rows the filters let through, once a read has come back
    /// with all of them: said in place of the estimate.
    exact: Option<u64>,
    /// The catalog's estimate of the table's rows, unfiltered.
    table_rows: u64,
    /// `SEQUELIZER_DEV_DATA_FILTER=<column>[:<value>[!]]`: the editor opened
    /// on that column (with that value typed, applied with `!`; `~` in
    /// place of `:` asks for "contains") once the columns are known,
    /// for screenshots. For development, never in normal use.
    dev_open: Option<String>,
    planning: Option<Task<()>>,
    /// The saved connection, whose AI switch says whether words are read.
    saved: Option<i64>,
    /// The filters before the ones words made, until they change again.
    before: Option<Vec<Filter>>,
}

impl EventEmitter<FilterEvent> for FilterBar {}

impl Focusable for FilterBar {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl FilterBar {
    pub(super) fn new(saved: Option<i64>, cx: &Context<Self>) -> Self {
        Self {
            saved,
            before: None,
            focus: cx.focus_handle(),
            columns: Vec::new(),
            filters: Vec::new(),
            draft: None,
            connection: None,
            table: None,
            applied: None,
            exact: None,
            table_rows: 0,
            dev_open: crate::switches::var("SEQUELIZER_DEV_DATA_FILTER").ok(),
            planning: None,
        }
    }

    /// The table whose rows are filtered: its columns, and where plans
    /// are asked. Filters on columns it no longer has are dropped.
    pub(super) fn set_table(
        &mut self,
        columns: Vec<(Box<str>, Box<str>)>,
        table_rows: u64,
        connection: Option<Connection>,
        table: Option<Arc<TableSource>>,
        cx: &mut Context<Self>,
    ) {
        self.table_rows = table_rows;
        self.filters
            .retain(|f| columns.iter().any(|(name, _)| *name == f.column));
        self.columns = columns;
        self.connection = connection;
        self.table = table;
        self.draft = None;
        self.plan_applied(cx);
        cx.notify();
    }

    pub(super) fn columns(&self) -> &[(Box<str>, Box<str>)] {
        &self.columns
    }

    pub(super) fn filters(&self) -> &[Filter] {
        &self.filters
    }

    /// The planner's estimate of the rows the filters let through, once
    /// asked; `None` without filters.
    pub(super) fn estimate(&self) -> Option<u64> {
        match &self.applied {
            Some(Planned::Ready { plan, .. }) if !self.filters.is_empty() => Some(plan.rows),
            _ => None,
        }
    }

    /// Adds a filter from elsewhere (a cell's "Filter by this value") and
    /// reads the rows again.
    /// Adds filters, read once for all of them.
    pub(super) fn add(&mut self, filters: Vec<Filter>, cx: &mut Context<Self>) {
        self.filters.extend(filters);
        self.draft = None;
        self.changed(cx);
    }

    /// Filters the table opens with, before its rows are read: no read
    /// is asked for now, the first one goes through them.
    pub(super) fn preset(&mut self, filters: Vec<Filter>, cx: &mut Context<Self>) {
        self.filters = filters;
        cx.notify();
    }

    /// Opens the editor: on filter `editing`, or a new one on `column`.
    pub(super) fn open(
        &mut self,
        editing: Option<usize>,
        column: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.columns.is_empty() {
            return;
        }
        let existing = editing.and_then(|i| self.filters.get(i));
        // A JSON path's filter comes from the JSON viewer; its chip can
        // only be removed.
        if existing.is_some_and(|f| f.test.kind() == TestKind::PathEquals) {
            return;
        }
        let column = existing
            .and_then(|f| self.columns.iter().position(|(name, _)| *name == f.column))
            .or(column)
            .filter(|at| *at < self.columns.len());
        let family = self.family(column);
        let kind = match existing.map(|f| f.test.kind()) {
            // "is" takes one value or several.
            Some(TestKind::OneOf) => TestKind::Equals,
            Some(kind) => kind,
            None => first_test(family),
        };
        let (text, unit, chosen) = match existing.map(|f| &f.test) {
            Some(
                Test::Equals(v)
                | Test::NotEquals(v)
                | Test::Contains(v)
                | Test::Above(v)
                | Test::Below(v)
                | Test::AtLeast(v)
                | Test::AtMost(v),
            ) => (v.to_string(), Unit::Hour, Vec::new()),
            Some(Test::InLast { amount, unit }) => (amount.to_string(), *unit, Vec::new()),
            // The draft's own copy: changing it leaves the filter as it is
            // until applied.
            Some(Test::OneOf(values)) => (String::new(), Unit::Hour, values.to_vec()),
            Some(Test::IsNull | Test::IsNotNull | Test::PathEquals { .. }) => {
                (String::new(), Unit::Hour, Vec::new())
            }
            None if kind == TestKind::InLast => ("1".to_owned(), Unit::Hour, Vec::new()),
            None => (String::new(), Unit::Hour, Vec::new()),
        };
        let field = cx.new(|cx| {
            TextField::new(&text, cx)
                .mono()
                .frameless()
                .with_placeholder("Type a value")
        });
        let hint = if self.takes_words(cx) {
            "A column, or in your own words"
        } else {
            "Find a column"
        };
        let find = cx.new(|cx| TextField::new("", cx).frameless().with_placeholder(hint));
        let events = [
            cx.subscribe_in(&field, window, |bar, _, event, _, cx| match event {
                FieldEvent::Changed => bar.draft_changed(cx),
                FieldEvent::Submit => bar.apply(cx),
            }),
            cx.subscribe_in(&find, window, |bar, _, event, window, cx| match event {
                FieldEvent::Changed => bar.stop_asking(cx),
                FieldEvent::Submit => bar.pick_found(window, cx),
            }),
        ];
        let first = if column.is_some() { &field } else { &find };
        first.read(cx).focus_handle(cx).focus(window, cx);
        self.draft = Some(Draft {
            editing,
            find,
            column,
            kind,
            field,
            unit,
            chosen,
            common: None,
            plan: None,
            testing: false,
            asked: None,
            note: None,
            _field_events: events,
            reading_common: None,
        });
        self.read_common(cx);
        self.draft_changed(cx);
    }

    fn family(&self, column: Option<usize>) -> Family {
        column
            .and_then(|at| self.columns.get(at))
            .map_or(Family::Other, |(_, type_name)| Family::of(type_name))
    }

    /// Typing goes back to the value after a choice is clicked.
    fn refocus(&self, window: &mut Window, cx: &mut App) {
        if let Some(draft) = &self.draft {
            draft.field.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.draft = None;
        cx.notify();
    }

    /// The columns whose names hold what is typed, with their places.
    fn found<'a>(&'a self, typed: &'a str) -> impl Iterator<Item = (usize, &'a str, Family)> {
        self.columns
            .iter()
            .enumerate()
            .filter(|(_, (name, _))| holds(name, typed))
            .map(|(at, (name, type_name))| (at, &**name, Family::of(type_name)))
    }

    /// Return in the box: the first column found, else what is typed as
    /// words; and the filters they became, once those are there.
    fn pick_found(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .draft
            .as_ref()
            .is_some_and(|draft| draft.asked.is_some())
        {
            self.apply_held(cx);
            return;
        }
        let first = self.draft.as_ref().and_then(|draft| {
            let find = draft.find.read(cx);
            self.found(find.text().trim()).next().map(|(at, ..)| at)
        });
        if let Some(at) = first {
            self.pick_column(at, cx);
            self.refocus(window, cx);
        } else {
            self.ask(cx);
        }
    }

    fn pick_column(&mut self, column: usize, cx: &mut Context<Self>) {
        let family = self.family(Some(column));
        let Some(draft) = self.draft.as_mut() else {
            return;
        };
        draft.column = Some(column);
        draft.testing = false;
        draft.note = None;
        draft.chosen.clear();
        draft.common = None;
        // Each type starts at the test that suits it best.
        draft.kind = first_test(family);
        let text = if draft.kind == TestKind::InLast {
            "1"
        } else {
            ""
        };
        draft.field.update(cx, |field, cx| field.set_text(text, cx));
        self.read_common(cx);
        self.draft_changed(cx);
    }

    fn pick_kind(&mut self, kind: TestKind, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.as_mut() else {
            return;
        };
        let was = draft.kind;
        draft.kind = kind;
        draft.testing = false;
        if (was == TestKind::InLast) != (kind == TestKind::InLast) {
            let text = if kind == TestKind::InLast { "1" } else { "" };
            draft.field.update(cx, |field, cx| field.set_text(text, cx));
        }
        self.draft_changed(cx);
    }

    fn pick_unit(&mut self, unit: Unit, cx: &mut Context<Self>) {
        if let Some(draft) = self.draft.as_mut() {
            draft.unit = unit;
        }
        self.draft_changed(cx);
    }

    fn toggle_tests(&mut self, cx: &mut Context<Self>) {
        if let Some(draft) = self.draft.as_mut() {
            draft.testing = !draft.testing;
        }
        cx.notify();
    }

    /// A common value pressed: chosen or let go for "is", the value
    /// otherwise.
    fn take_value(&mut self, value: &str, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.as_mut() else {
            return;
        };
        let typed = draft.field.read(cx).text().trim() == value;
        let text = if typed { "" } else { value };
        if let Some(at) = draft.chosen.iter().position(|v| &**v == value) {
            draft.chosen.remove(at);
        } else if draft.kind == TestKind::Equals && !typed {
            draft.chosen.push(value.into());
        } else {
            draft.field.update(cx, |field, cx| field.set_text(text, cx));
        }
        self.draft_changed(cx);
    }

    /// Reads the draft column's commonest values, for the family that has
    /// a handful of them.
    fn read_common(&mut self, cx: &Context<Self>) {
        let family = self.family(self.draft.as_ref().and_then(|d| d.column));
        let (Some(draft), Some(connection), Some(table)) =
            (self.draft.as_mut(), &self.connection, &self.table)
        else {
            return;
        };
        if matches!(family, Family::Json | Family::Time) {
            return;
        }
        let Some((column, _)) = draft.column.and_then(|at| self.columns.get(at)) else {
            return;
        };
        let reading = connection.common_values(&table.schema, &table.name, column);
        draft.reading_common = Some(cx.spawn(async move |bar, cx| {
            // Statistics that can't be read leave the editor without them.
            let values = reading.await.unwrap_or_default();
            bar.update(cx, |bar, cx| {
                if let Some(draft) = bar.draft.as_mut() {
                    draft.common = Some(values);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// The draft as a filter, when it has what its test needs.
    fn drafted(&self, cx: &App) -> Option<Filter> {
        let draft = self.draft.as_ref()?;
        let (column, type_name) = self.columns.get(draft.column?)?;
        let test = test_of(
            draft.kind,
            draft.field.read(cx).text(),
            draft.unit,
            &draft.chosen,
        )?;
        Some(Filter {
            // The filter's own copies: it outlives the editor.
            column: column.clone(),
            type_name: type_name.clone(),
            test,
        })
    }

    /// The filters as they would be with the draft applied.
    fn with_draft(&self, cx: &App) -> Vec<Filter> {
        // A copy to try the draft in, leaving the applied ones as they are.
        let mut filters = self.filters.clone();
        if let Some(filter) = self.drafted(cx) {
            match self.draft.as_ref().and_then(|d| d.editing) {
                Some(at) if at < filters.len() => {
                    if let Some(slot) = filters.get_mut(at) {
                        *slot = filter;
                    }
                }
                _ => filters.push(filter),
            }
        }
        filters
    }

    /// The draft changed: once typing pauses, ask for its plan.
    fn draft_changed(&mut self, cx: &mut Context<Self>) {
        let complete = self.drafted(cx).is_some();
        let filters = self.with_draft(cx);
        if let Some(draft) = self.draft.as_mut() {
            draft.plan = None;
        }
        // Only a whole filter has a plan worth asking for.
        self.planning = complete.then(|| self.ask_plan(filters, true, cx)).flatten();
        cx.notify();
    }

    /// The applied filters changed: their estimate, for the bar's end.
    fn plan_applied(&mut self, cx: &Context<Self>) {
        self.applied = None;
        if self.filters.is_empty() {
            return;
        }
        // A copy for the plan's table: the applied filters stay with the bar.
        let filters = self.filters.clone();
        self.planning = self.ask_plan(filters, false, cx);
    }

    fn ask_plan(
        &self,
        filters: Vec<Filter>,
        for_draft: bool,
        cx: &Context<Self>,
    ) -> Option<Task<()>> {
        let connection = self.connection.clone()?;
        let table = self.table.as_ref()?;
        let planned = Arc::new(TableSource {
            filters: filters.into(),
            // The plan's own table: the same one with these filters.
            ..TableSource::clone(table)
        });
        Some(cx.spawn(async move |bar, cx| {
            if for_draft {
                cx.background_executor().timer(PAUSE).await;
            }
            bar.update(cx, |bar, cx| bar.set_plan(Planned::Asking, for_draft, cx))
                .ok();
            let plan = connection.plan_rows(&planned).await;
            let planned = match plan {
                Ok(plan) => Planned::Ready { plan },
                Err(error) => Planned::Refused(error.to_string().into()),
            };
            bar.update(cx, |bar, cx| bar.set_plan(planned, for_draft, cx))
                .ok();
        }))
    }

    fn set_plan(&mut self, planned: Planned, for_draft: bool, cx: &mut Context<Self>) {
        if for_draft {
            if let Some(draft) = self.draft.as_mut() {
                draft.plan = Some(planned);
            }
        } else {
            self.applied = Some(planned);
        }
        cx.notify();
    }

    /// The draft becomes a filter, if it is complete.
    fn apply(&mut self, cx: &mut Context<Self>) {
        let Some(filter) = self.drafted(cx) else {
            return;
        };
        match self.draft.as_ref().and_then(|d| d.editing) {
            Some(at) if at < self.filters.len() => {
                if let Some(slot) = self.filters.get_mut(at) {
                    *slot = filter;
                }
            }
            _ => self.filters.push(filter),
        }
        self.draft = None;
        self.changed(cx);
    }

    /// Puts `filter` in place of the one at `at`; the rows are read again.
    pub(super) fn replace(&mut self, at: usize, filter: Filter, cx: &mut Context<Self>) {
        if let Some(slot) = self.filters.get_mut(at) {
            *slot = filter;
            self.draft = None;
            self.changed(cx);
        }
    }

    /// Removes every filter; the rows are read again.
    pub(super) fn clear(&mut self, cx: &mut Context<Self>) {
        if !self.filters.is_empty() {
            self.filters.clear();
            self.draft = None;
            self.changed(cx);
        }
    }

    /// A column's commonest values, asked on the bar's connection, when
    /// it has one.
    pub(super) fn ask_common(
        &self,
        column: &str,
    ) -> Option<impl Future<Output = Result<crate::db::CommonValues, crate::db::Error>> + 'static>
    {
        let (connection, table) = (self.connection.as_ref()?, self.table.as_ref()?);
        Some(connection.common_values(&table.schema, &table.name, column))
    }

    pub(super) fn remove(&mut self, at: usize, cx: &mut Context<Self>) {
        if at < self.filters.len() {
            self.filters.remove(at);
            self.draft = None;
            self.changed(cx);
        }
    }

    /// The read through the filters came back whole, with `rows` rows.
    pub(super) fn counted(&mut self, rows: u64, cx: &mut Context<Self>) {
        self.exact = Some(rows);
        cx.notify();
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.exact = None;
        self.before = None;
        self.plan_applied(cx);
        cx.emit(FilterEvent::Changed);
        cx.notify();
    }

    // ---- Drawing ----

    fn chip(
        at: usize,
        filter: &Filter,
        editor: Option<AnyElement>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let editing = editor.is_some();
        let chip = div()
            .id(("filter-chip", at))
            .debug_selector(move || format!("filter-chip-{at}"))
            .h(px(CONTROL - 2.))
            .flex()
            .items_center()
            .gap(px(S1))
            .pl(px(S2))
            .pr(px(S1))
            .rounded(px(RADIUS))
            .bg(rgb(if editing {
                palette.selection
            } else {
                palette.chip
            }))
            .small()
            .text_color(rgb(palette.chip_text))
            .cursor_pointer()
            .child(filter.describe())
            .child(
                div()
                    .id(("filter-remove", at))
                    .debug_selector(move || format!("filter-remove-{at}"))
                    .p(px(HAIR))
                    .rounded(px(RADIUS_SMALL))
                    .hover(|s| s.bg(rgb(palette.hover)))
                    .child(icon(Icon::Close, 12., palette.muted))
                    .on_click(cx.listener(move |bar, _, _, cx| {
                        cx.stop_propagation();
                        bar.remove(at, cx);
                    })),
            )
            .on_click(cx.listener(move |bar, _, window, cx| bar.open(Some(at), None, window, cx)));
        div()
            .relative()
            .flex_none()
            .child(chip)
            .children(editor)
            .into_any_element()
    }

    /// How many rows the filters let through: counted once every one has
    /// been read, the planner's estimate before.
    fn matching(&self, palette: &Palette) -> Option<AnyElement> {
        if self.filters.is_empty() {
            return None;
        }
        let said = match (self.exact, &self.applied) {
            (Some(1), _) => "1 row matches".to_owned(),
            (Some(rows), _) => format!("{} rows match", units::grouped(rows)),
            (None, Some(Planned::Ready { plan, .. })) => {
                format!("About {} match", units::count(plan.rows, "row", "rows"))
            }
            (None, _) => return None,
        };
        Some(
            div()
                .debug_selector(|| "filter-matching".to_owned())
                .flex_none()
                .small()
                .tabular()
                .text_color(rgb(palette.muted))
                .child(said)
                .into_any_element(),
        )
    }

    /// The list under "+ Filter" or a chip: the columns, the one picked
    /// opened on its test and values.
    fn editor(
        &self,
        draft: &Draft,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let typed = draft.find.read(cx).text().trim();
        let columns: Vec<AnyElement> = self
            .found(typed)
            .map(|(at, name, family)| {
                let picked = draft.column == Some(at);
                div()
                    .child(Self::column_row(at, name, family, picked, palette, cx))
                    .children(picked.then(|| Self::test_and_values(draft, family, palette, cx)))
                    .into_any_element()
            })
            .collect();
        let none = columns.is_empty();
        let ask = self.words_row(typed, none, palette, cx);
        let is_asked = draft.asked.is_some();
        let complete = draft
            .holds()
            .map_or_else(|| !is_asked && self.drafted(cx).is_some(), Held::may_apply);
        let list = div()
            .id("filter-columns")
            .max_h(px(LIST))
            .overflow_y_scroll()
            .p(px(S1))
            .children(columns)
            .when(none && ask.is_none(), |d| {
                d.child(
                    div()
                        .p(px(S2))
                        .small()
                        .text_color(rgb(palette.muted))
                        .child("No column by that name"),
                )
            })
            .children(ask);
        let list = match &draft.asked {
            Some(asked) => Self::asked_view(asked, palette),
            None => list.into_any_element(),
        };
        let panel = div()
            .id("filter-editor")
            .debug_selector(|| "filter-editor".to_owned())
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|bar, _: &Close, _, cx| bar.close(cx)))
            .occlude()
            .mt(px(S1))
            .w(px(EDITOR))
            .flex()
            .flex_col()
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .shadow(popover_shadow(palette))
            .body()
            .text_color(rgb(palette.work_text))
            // Entity handles are cheap references.
            .child(
                row()
                    .h(px(FIND))
                    .px(px(S3))
                    .border_b_1()
                    .border_color(rgb(palette.border))
                    .child(mark(Some(Icon::Search), palette.muted))
                    .child(div().flex_1().min_w_0().child(draft.find.clone())),
            )
            .child(list)
            .child(self.foot(draft, complete, palette, cx));
        div()
            .absolute()
            .top_full()
            .left_0()
            .child(backdrop(window, cx, |bar: &mut Self, cx| bar.close(cx)))
            .child(deferred(anchored().snap_to_window().child(panel)).with_priority(1))
            .into_any_element()
    }

    /// Under the list: what to know before applying it, and Apply.
    fn foot(
        &self,
        draft: &Draft,
        complete: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> gpui::Div {
        row()
            .h(px(FIND + S1))
            .pl(px(S3))
            .pr(px(S2))
            .border_t_1()
            .border_color(rgb(palette.border))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .children(self.warning(draft, palette)),
            )
            .when_some(draft.editing, |d, at| {
                d.child(
                    Button::new("filter-delete", "Remove")
                        .kind(Kind::Quiet)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(move |bar, _, _, cx| bar.remove(at, cx))),
                )
            })
            .children(Self::converse_button(draft, palette, cx))
            .child(
                Button::new("filter-apply", "Apply")
                    .kind(Kind::Primary)
                    .small()
                    .disabled(!complete)
                    .render(palette)
                    .debug_selector(|| "filter-apply".to_owned())
                    .on_click(cx.listener(|bar, _, _, cx| {
                        if bar.draft.as_ref().is_some_and(|d| d.asked.is_some()) {
                            bar.apply_held(cx);
                        } else {
                            bar.apply(cx);
                        }
                    })),
            )
    }

    fn column_row(
        at: usize,
        name: &str,
        family: Family,
        picked: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        row()
            .id(("filter-column", at))
            .debug_selector(move || format!("filter-column-{at}"))
            .rounded(px(RADIUS))
            .cursor_pointer()
            .when(picked, |d| d.bg(rgb(palette.selection)))
            .when(!picked, |d| d.hover(|s| s.bg(rgb(palette.hover))))
            .child(mark(Some(family_icon(family)), palette.muted))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .mono()
                    .child(name.to_owned()),
            )
            .on_click(cx.listener(move |bar, _, window, cx| {
                bar.pick_column(at, cx);
                bar.refocus(window, cx);
            }))
    }

    /// Under the column picked: what it is tested for, the value, and the
    /// values it holds most.
    fn test_and_values(
        draft: &Draft,
        family: Family,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> gpui::Div {
        // While the tests are listed they stand where the values do.
        let under = if draft.testing {
            Some(Self::tests(draft, family, palette, cx))
        } else if draft.kind == TestKind::InLast {
            Some(Self::units(draft, palette, cx))
        } else {
            Self::common_values(draft, palette, cx)
        };
        div()
            .pb(px(S1))
            .children(draft.note.clone().map(|note| {
                div()
                    .debug_selector(|| "filter-note".to_owned())
                    // Its words share the values' edge.
                    .pl(px(S2 + MARK + S2))
                    .pr(px(S2))
                    .py(px(S1))
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(note)
            }))
            .child(
                row()
                    .child(mark(None, palette.muted))
                    .child(Self::test_button(draft, family, palette, cx))
                    .when(draft.kind.takes_value(), |d| {
                        d.child(div().flex_1().min_w_0().child(draft.field.clone()))
                    }),
            )
            .children(under)
    }

    /// What the column can be tested for, the one in force ticked.
    fn tests(draft: &Draft, family: Family, palette: &Palette, cx: &Context<Self>) -> gpui::Div {
        let tests = family
            .tests()
            .iter()
            .enumerate()
            // "is" takes several values itself.
            .filter(|(_, kind)| **kind != TestKind::OneOf);
        div().children(tests.map(|(at, &kind)| {
            let on = kind == draft.kind;
            value_row(("filter-tests", at), kind.words(family), on, palette)
                .debug_selector(move || format!("filter-tests-{at}"))
                .on_click(cx.listener(move |bar, _, window, cx| {
                    bar.pick_kind(kind, cx);
                    bar.refocus(window, cx);
                }))
        }))
    }

    /// The test, pressed to pick another.
    fn test_button(
        draft: &Draft,
        family: Family,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        div()
            .id("filter-test")
            .debug_selector(|| "filter-test".to_owned())
            .flex_none()
            .flex()
            .items_center()
            .gap(px(S1))
            .cursor_pointer()
            .text_color(rgb(palette.muted))
            .hover(|s| s.text_color(rgb(palette.work_text)))
            .child(draft.kind.words(family))
            .child(icon(Icon::ChevronDown, 12., palette.muted))
            .on_click(cx.listener(|bar, _, window, cx| {
                bar.toggle_tests(cx);
                bar.refocus(window, cx);
            }))
    }

    /// Minutes, hours, days or weeks, for "in the last".
    fn units(draft: &Draft, palette: &Palette, cx: &Context<Self>) -> gpui::Div {
        let amount = draft.field.read(cx).text().trim().parse().unwrap_or(2);
        div().children(Unit::ALL.into_iter().map(|unit| {
            let id = SharedString::from(format!("filter-unit-{}", unit.word(1)));
            value_row(id, unit.word(amount), draft.unit == unit, palette).on_click(cx.listener(
                move |bar, _, window, cx| {
                    bar.pick_unit(unit, cx);
                    bar.refocus(window, cx);
                },
            ))
        }))
    }

    /// The values the column holds most, from the server's statistics, and
    /// the share of its rows with each.
    fn common_values(draft: &Draft, palette: &Palette, cx: &Context<Self>) -> Option<gpui::Div> {
        if !draft.kind.takes_value() || draft.kind == TestKind::InLast {
            return None;
        }
        let values = draft.common.as_ref().filter(|values| !values.is_empty())?;
        let typed = draft.field.read(cx).text().trim();
        let rows = values.iter().enumerate().map(|(at, (value, share))| {
            let on = typed == &**value || draft.chosen.contains(value);
            // The press's own copy of the value.
            let taken = value.clone();
            value_row(("filter-common", at), value.to_string(), on, palette)
                .mono()
                .debug_selector(move || format!("filter-common-{at}"))
                .child(
                    div()
                        .flex_none()
                        .ui()
                        .caption()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(units::percent(*share)),
                )
                .on_click(cx.listener(move |bar, _, window, cx| {
                    bar.take_value(&taken, cx);
                    bar.refocus(window, cx);
                }))
        });
        Some(div().children(rows))
    }

    /// What the person should know before applying it: that the server
    /// can't read it, or must read the whole of a big table for it.
    fn warning(&self, draft: &Draft, palette: &Palette) -> Option<AnyElement> {
        let said = match draft.plan.as_ref()? {
            Planned::Refused(why) => why.to_string(),
            Planned::Ready { plan } if plan.index.is_none() && self.table_rows >= BIG => {
                format!(
                    "No index: reads all {} rows",
                    units::compact(self.table_rows)
                )
            }
            Planned::Ready { .. } | Planned::Asking => return None,
        };
        Some(
            div()
                .debug_selector(|| "filter-warning".to_owned())
                .caption()
                .text_color(rgb(palette.warning))
                .child(said)
                .into_any_element(),
        )
    }
}

/// Whether `name` holds `typed`, in any case.
pub(super) fn holds(name: &str, typed: &str) -> bool {
    typed.is_empty() || name.to_lowercase().contains(&typed.to_lowercase())
}

/// The mark of a column's type, as the board draws it.
pub(super) const fn family_icon(family: Family) -> Icon {
    match family {
        Family::Number => Icon::Hash,
        Family::Time => Icon::Calendar,
        Family::Text => Icon::Letters,
        Family::Boolean => Icon::Check,
        Family::Json | Family::Other => Icon::Type,
    }
}

/// A row of the list: one height, one gap, whatever it holds.
pub(super) fn row() -> gpui::Div {
    div()
        .flex_none()
        .h(px(ROW))
        .px(px(S2))
        .flex()
        .items_center()
        .gap(px(S2))
}

/// What stands before a row's words, or the room for it.
pub(super) fn mark(which: Option<Icon>, ink: u32) -> gpui::Div {
    div()
        .flex_none()
        .w(px(MARK))
        .children(which.map(|which| icon(which, MARK, ink)))
}

/// A value to press, ticked while it is chosen.
pub(super) fn value_row(
    id: impl Into<ElementId>,
    words: impl Into<SharedString>,
    on: bool,
    palette: &Palette,
) -> gpui::Stateful<gpui::Div> {
    row()
        .id(id)
        .rounded(px(RADIUS))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(palette.hover)))
        .child(mark(on.then_some(Icon::Check), palette.accent))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(on, |d| d.text_color(rgb(palette.chip_text)))
                .child(words.into()),
        )
}

/// The test a family starts at: its likeliest.
pub(super) fn first_test(family: Family) -> TestKind {
    family.tests().first().copied().unwrap_or(TestKind::Equals)
}

/// The test the editor's choices make, when they are complete: a value
/// where one is needed (several make "is" any of them), a whole number
/// above zero for "in the last".
pub(super) fn test_of(kind: TestKind, text: &str, unit: Unit, chosen: &[Box<str>]) -> Option<Test> {
    let text = text.trim();
    let value = || (!text.is_empty()).then(|| Box::from(text));
    Some(match kind {
        TestKind::NotEquals => Test::NotEquals(value()?),
        TestKind::Contains => Test::Contains(value()?),
        TestKind::Above => Test::Above(value()?),
        TestKind::Below => Test::Below(value()?),
        TestKind::AtLeast => Test::AtLeast(value()?),
        TestKind::AtMost => Test::AtMost(value()?),
        TestKind::IsNull => Test::IsNull,
        TestKind::IsNotNull => Test::IsNotNull,
        TestKind::PathEquals => return None,
        TestKind::InLast => Test::InLast {
            amount: text.parse().ok().filter(|n| *n > 0)?,
            unit,
        },
        TestKind::Equals | TestKind::OneOf => {
            // The test's own list: what was chosen, and what is typed.
            let values: Vec<Box<str>> = chosen
                .iter()
                .cloned()
                .chain(value().filter(|v| !chosen.contains(v)))
                .collect();
            match values.as_slice() {
                [] => return None,
                [one] => Test::Equals(one.clone()),
                _ => Test::OneOf(values.into()),
            }
        }
    })
}

impl Render for FilterBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.columns.is_empty()
            && self.connection.is_some()
            && let Some(asked) = self.dev_open.take()
        {
            // `column~value` asks for "contains" instead of the column's
            // first test.
            let contains = !asked.contains(':') && asked.contains('~');
            let (column, value) = asked
                .split_once(if contains { '~' } else { ':' })
                .unwrap_or((&asked, ""));
            // A trailing `!` applies it too.
            let (value, apply) = value
                .strip_suffix('!')
                .map_or((value, false), |value| (value, true));
            let at = self.columns.iter().position(|(name, _)| &**name == column);
            // The deferred call's own copy of the value.
            let value = value.to_owned();
            cx.defer_in(window, move |bar, window, cx| {
                bar.open(None, at, window, cx);
                // `?unpaid, over 100` says it in words and asks.
                if let Some(said) = asked.strip_prefix('?') {
                    if let Some(draft) = &bar.draft {
                        draft.find.update(cx, |find, cx| find.set_text(said, cx));
                    }
                    bar.ask(cx);
                    return;
                }
                if contains {
                    bar.pick_kind(TestKind::Contains, cx);
                }
                if let Some(draft) = &bar.draft
                    && !value.is_empty()
                {
                    draft
                        .field
                        .update(cx, |field, cx| field.set_text(&value, cx));
                }
                if apply {
                    // After the first rows have come, so a read through
                    // the filter shows over them.
                    cx.spawn(async move |bar, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(1500))
                            .await;
                        bar.update(cx, Self::apply).ok();
                    })
                    .detach();
                }
            });
        }
        let palette = theme::palette(cx);
        // The list opens under what was pressed: a chip, or "+ Filter".
        let mut editor = self
            .draft
            .as_ref()
            .map(|draft| self.editor(draft, window, palette, cx));
        let editing = self.draft.as_ref().and_then(|draft| draft.editing);
        let chips: Vec<AnyElement> = self
            .filters
            .iter()
            .enumerate()
            .map(|(at, filter)| {
                let under = (editing == Some(at)).then(|| editor.take()).flatten();
                Self::chip(at, filter, under, palette, cx)
            })
            .collect();
        div()
            .w_full()
            .flex_none()
            .h(px(DATA_BAR))
            .flex()
            .items_center()
            .gap(px(S2))
            .pl(px(PAGE))
            .pr(px(S2))
            .children(chips)
            .child(
                div()
                    .relative()
                    .flex_none()
                    // Alone, its words line up with the tabs above.
                    .when(self.filters.is_empty(), |d| d.ml(px(-S2)))
                    .child(
                        Button::new("filter-add", "Filter")
                            .kind(Kind::Quiet)
                            .icon(Icon::Plus)
                            .small()
                            .render(palette)
                            .debug_selector(|| "filter-add".to_owned())
                            .on_click(
                                cx.listener(|bar, _, window, cx| bar.open(None, None, window, cx)),
                            ),
                    )
                    .children(editor),
            )
            .children(self.undo_button(palette, cx))
            .child(div().flex_1())
            .children(self.matching(palette))
    }
}

#[cfg(test)]
#[path = "filters_tests.rs"]
mod tests;
