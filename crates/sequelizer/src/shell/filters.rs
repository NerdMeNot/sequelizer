//! The filter bar over a table's Data: a chip for each filter, "+ Filter",
//! and the editor that makes or changes one. The server reads the rows
//! through the filters; while one is being written, the server's plan for
//! it (its estimate and the index it would use) is asked once typing
//! pauses, and the column's commonest values come from its statistics.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    KeyBinding, ParentElement, Render, SharedString, Styled, Subscription, Task, Window, actions,
    deferred, div, prelude::*, px, rgb,
};
use sequelizer_engine::filter::{Family, Filter, Test, TestKind, Unit};

use crate::assets::Icon;
use crate::db::{Connection, RowsPlan, TableSource, where_clause};
use crate::field::{FieldEvent, TextField};
use crate::theme::size::{CONTROL, RADIUS, RADIUS_LARGE, RADIUS_SMALL, S1, S2, S3, S4, TOOLBAR};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, icon, popover_shadow};
use crate::units;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterEvent {
    /// The filters changed: read the rows again.
    Changed,
}

/// The server's plan for the filters, and how long it took to answer.
#[derive(Debug, Clone)]
enum Planned {
    Asking,
    Ready {
        plan: RowsPlan,
        took: Duration,
    },
    /// The server refused the filters as written (a value that isn't of
    /// the column's type, say): its words.
    Refused(SharedString),
}

/// Which list is open in the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pick {
    Column,
    Test,
}

/// A filter being made or changed.
struct Draft {
    /// The filter it replaces, by place; a new one otherwise.
    editing: Option<usize>,
    column: usize,
    kind: TestKind,
    field: Entity<TextField>,
    unit: Unit,
    /// For "is one of": the values chosen, in the order they were.
    chosen: Vec<Box<str>>,
    /// The column's commonest values and their shares, once read.
    common: Option<Vec<(Box<str>, f32)>>,
    plan: Option<Planned>,
    pick: Option<Pick>,
    _field_events: Subscription,
    reading_common: Option<Task<()>>,
}

pub struct FilterBar {
    appearance: Appearance,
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
}

impl EventEmitter<FilterEvent> for FilterBar {}

impl Focusable for FilterBar {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl FilterBar {
    pub(super) fn new(appearance: Appearance, cx: &Context<Self>) -> Self {
        Self {
            appearance,
            focus: cx.focus_handle(),
            columns: Vec::new(),
            filters: Vec::new(),
            draft: None,
            connection: None,
            table: None,
            applied: None,
            exact: None,
            table_rows: 0,
            dev_open: std::env::var("SEQUELIZER_DEV_DATA_FILTER").ok(),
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

    pub(super) fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        if let Some(draft) = &self.draft {
            draft
                .field
                .update(cx, |field, cx| field.set_appearance(appearance, cx));
        }
        cx.notify();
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
            .unwrap_or(0)
            .min(self.columns.len() - 1);
        let family = self.family(column);
        let kind = existing.map_or_else(|| first_test(family), |f| f.test.kind());
        let (text, unit, chosen) = match existing.map(|f| &f.test) {
            Some(
                Test::Equals(v)
                | Test::NotEquals(v)
                | Test::Contains(v)
                | Test::Above(v)
                | Test::Below(v),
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
        let appearance = self.appearance;
        let field = cx.new(|cx| {
            let mut field = TextField::new(&text, cx).mono();
            field.set_appearance(appearance, cx);
            field
        });
        let events = cx.subscribe_in(&field, window, |bar, _, event, _, cx| match event {
            FieldEvent::Changed => bar.draft_changed(cx),
            FieldEvent::Submit => bar.apply(cx),
        });
        field.read(cx).focus_handle(cx).focus(window);
        self.draft = Some(Draft {
            editing,
            column,
            kind,
            field,
            unit,
            chosen,
            common: None,
            plan: None,
            pick: None,
            _field_events: events,
            reading_common: None,
        });
        self.read_common(cx);
        self.draft_changed(cx);
    }

    fn family(&self, column: usize) -> Family {
        self.columns
            .get(column)
            .map_or(Family::Other, |(_, type_name)| Family::of(type_name))
    }

    /// Typing goes back to the value after a choice is clicked.
    fn refocus(&self, window: &mut Window, cx: &App) {
        if let Some(draft) = &self.draft {
            draft.field.read(cx).focus_handle(cx).focus(window);
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.draft = None;
        cx.notify();
    }

    fn pick_column(&mut self, column: usize, cx: &mut Context<Self>) {
        let family = self.family(column);
        let Some(draft) = self.draft.as_mut() else {
            return;
        };
        draft.column = column;
        draft.pick = None;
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
        draft.pick = None;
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

    fn toggle_pick(&mut self, pick: Pick, cx: &mut Context<Self>) {
        if let Some(draft) = self.draft.as_mut() {
            draft.pick = (draft.pick != Some(pick)).then_some(pick);
        }
        cx.notify();
    }

    /// A common value clicked: chosen or not for "is one of", the value
    /// otherwise.
    fn take_value(&mut self, value: &str, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.as_mut() else {
            return;
        };
        if draft.kind == TestKind::OneOf {
            if let Some(at) = draft.chosen.iter().position(|v| &**v == value) {
                draft.chosen.remove(at);
            } else {
                draft.chosen.push(value.into());
            }
        } else {
            draft
                .field
                .update(cx, |field, cx| field.set_text(value, cx));
        }
        self.draft_changed(cx);
    }

    /// Reads the draft column's commonest values, for the family that has
    /// a handful of them.
    fn read_common(&mut self, cx: &Context<Self>) {
        let family = self.family(self.draft.as_ref().map_or(0, |d| d.column));
        let (Some(draft), Some(connection), Some(table)) =
            (self.draft.as_mut(), &self.connection, &self.table)
        else {
            return;
        };
        if matches!(family, Family::Json | Family::Time) {
            return;
        }
        let Some((column, _)) = self.columns.get(draft.column) else {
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
        let (column, type_name) = self.columns.get(draft.column)?;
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
            let asked = Instant::now();
            let plan = connection.plan_rows(&planned).await;
            let planned = match plan {
                Ok(plan) => Planned::Ready {
                    plan,
                    took: asked.elapsed(),
                },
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
    ) -> Option<impl Future<Output = Result<crate::db::CommonValues, sequelizer_pg::Error>> + 'static>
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
        self.plan_applied(cx);
        cx.emit(FilterEvent::Changed);
        cx.notify();
    }

    // ---- Drawing ----

    fn chip(
        &self,
        at: usize,
        filter: &Filter,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let editing = self.draft.as_ref().and_then(|d| d.editing) == Some(at);
        div()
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
            .body()
            .text_color(rgb(palette.work_text))
            .cursor_pointer()
            .child(filter.describe())
            .child(
                div()
                    .id(("filter-remove", at))
                    .debug_selector(move || format!("filter-remove-{at}"))
                    .p(px(2.))
                    .rounded(px(RADIUS_SMALL))
                    .hover(|s| s.bg(rgb(palette.hover)))
                    .child(icon(Icon::Close, 12., palette.muted))
                    .on_click(cx.listener(move |bar, _, _, cx| {
                        cx.stop_propagation();
                        bar.remove(at, cx);
                    })),
            )
            .on_click(cx.listener(move |bar, _, window, cx| bar.open(Some(at), None, window, cx)))
            .into_any_element()
    }

    /// What the bar says at its end: the estimate for the filters.
    fn estimate_note(&self, palette: &Palette) -> Option<AnyElement> {
        if self.filters.is_empty() {
            return None;
        }
        let text = match (&self.applied, self.exact) {
            (_, Some(rows)) => units::count(rows, "row", "rows"),
            (Some(Planned::Ready { plan, took }), None) => format!(
                "{} (est.) · {}",
                units::count(plan.rows, "row", "rows"),
                units::duration(*took)
            ),
            (Some(Planned::Asking) | None, None) => "estimating…".to_owned(),
            (Some(Planned::Refused(_)), None) => "no estimate".to_owned(),
        };
        Some(
            div()
                .flex_none()
                .body()
                .tabular()
                .text_color(rgb(palette.muted))
                .child(text)
                .into_any_element(),
        )
    }

    fn editor(&self, draft: &Draft, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let family = self.family(draft.column);
        let (column, type_name) = self
            .columns
            .get(draft.column)
            .map_or(("", ""), |(n, t)| (&**n, &**t));
        let table = self.table.as_ref().map_or("", |t| &*t.name);
        let value = Self::value_input(draft, palette, cx);
        let pick_list = self.pick_list(draft, family, palette, cx);
        let common = Self::common_values(draft, column, palette, cx);
        let chosen = (draft.kind == TestKind::OneOf && !draft.chosen.is_empty()).then(|| {
            div()
                .caption()
                .text_color(rgb(palette.muted))
                .child(format!(
                    "Chosen: {}. Type another and press ↵ to add it.",
                    draft.chosen.join(", ")
                ))
        });
        let sql = where_clause(&self.with_draft(cx));
        let plan = draft
            .plan
            .as_ref()
            .map(|planned| self.plan_note(planned, palette));
        let complete = self.drafted(cx).is_some();
        let editing = draft.editing;
        div()
            .id("filter-editor")
            .debug_selector(|| "filter-editor".to_owned())
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|bar, _: &Close, _, cx| bar.close(cx)))
            .occlude()
            .absolute()
            .top(px(TOOLBAR + 2.))
            .left(px(S3))
            .w(px(600.))
            .p(px(S4))
            .flex()
            .flex_col()
            .gap(px(S3))
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .shadow(popover_shadow(palette))
            .text_color(rgb(palette.work_text))
            .child(div().body().semibold().child(format!("Filter {table}")))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(Self::picker(
                        draft,
                        "filter-column",
                        column.to_owned(),
                        Pick::Column,
                        palette,
                        cx,
                    ))
                    .child(Self::picker(
                        draft,
                        "filter-test",
                        draft.kind.words(family).to_owned(),
                        Pick::Test,
                        palette,
                        cx,
                    ))
                    .child(value),
            )
            .children(pick_list)
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(format!("{column} is {type_name}")),
            )
            .children(common)
            .children(chosen)
            .when(!sql.is_empty(), |d| {
                d.child(
                    div()
                        .p(px(S3))
                        .rounded(px(RADIUS))
                        .bg(rgb(palette.stripe))
                        .mono()
                        .child(sql),
                )
            })
            .children(plan)
            .child(Self::buttons(complete, editing, palette, cx))
            .into_any_element()
    }

    /// A picker's button: the column, or the test.
    fn picker(
        draft: &Draft,
        id: &'static str,
        text: String,
        pick: Pick,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .h(px(CONTROL))
            .w(px(160.))
            .flex()
            .items_center()
            .justify_between()
            .px(px(S2))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(if draft.pick == Some(pick) {
                palette.focus
            } else {
                palette.border
            }))
            .bg(rgb(palette.input))
            .cursor_pointer()
            .child(div().body().truncate().child(text))
            .child(icon(Icon::ChevronDown, 12., palette.muted))
            .on_click(cx.listener(move |bar, _, window, cx| {
                bar.toggle_pick(pick, cx);
                bar.refocus(window, cx);
            }))
    }

    /// Apply, Remove (for a filter being changed) and Cancel.
    fn buttons(
        complete: bool,
        editing: Option<usize>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(
                Button::new("filter-apply", "Apply")
                    .kind(Kind::Primary)
                    .keys("↵")
                    .disabled(!complete)
                    .render(palette)
                    .debug_selector(|| "filter-apply".to_owned())
                    .on_click(cx.listener(|bar, _, _, cx| bar.apply(cx))),
            )
            .when_some(editing, |d, at| {
                d.child(
                    Button::new("filter-delete", "Remove filter")
                        .render(palette)
                        .on_click(cx.listener(move |bar, _, _, cx| bar.remove(at, cx))),
                )
            })
            .child(div().flex_1())
            .child(
                Button::new("filter-cancel", "Cancel")
                    .kind(Kind::Quiet)
                    .keys("esc")
                    .render(palette)
                    .on_click(cx.listener(|bar, _, _, cx| bar.close(cx))),
            )
    }

    /// The value the test needs, if any: a field, or an amount and unit.
    fn value_input(draft: &Draft, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        match draft.kind {
            TestKind::IsNull | TestKind::IsNotNull => div().flex_1().into_any_element(),
            TestKind::InLast => div()
                .flex_1()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(div().w(px(64.)).child(draft.field.clone()))
                .children(Unit::ALL.iter().map(|&unit| {
                    let on = draft.unit == unit;
                    let amount = draft.field.read(cx).text().trim().parse().unwrap_or(2);
                    div()
                        .id(SharedString::from(format!("filter-unit-{}", unit.word(1))))
                        .h(px(CONTROL - 4.))
                        .px(px(S2))
                        .flex()
                        .items_center()
                        .rounded(px(RADIUS))
                        .body()
                        .cursor_pointer()
                        .when(on, |d| d.bg(rgb(palette.selection)).semibold())
                        .when(!on, |d| d.hover(|s| s.bg(rgb(palette.hover))))
                        .child(unit.word(amount))
                        .on_click(cx.listener(move |bar, _, window, cx| {
                            bar.pick_unit(unit, cx);
                            bar.refocus(window, cx);
                        }))
                }))
                .into_any_element(),
            _ => div().flex_1().child(draft.field.clone()).into_any_element(),
        }
    }

    /// The open picker's options: the columns, or the tests.
    fn pick_list(
        &self,
        draft: &Draft,
        family: Family,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        draft.pick.map(|pick| match pick {
            Pick::Column => list(
                self.columns.iter().enumerate().map(|(i, (name, ty))| {
                    (
                        format!("{name}"),
                        Some(ty.to_string()),
                        i == draft.column,
                        cx.listener(move |bar: &mut Self, _: &gpui::ClickEvent, window, cx| {
                            bar.pick_column(i, cx);
                            bar.refocus(window, cx);
                        }),
                    )
                }),
                "filter-columns",
                palette,
            ),
            Pick::Test => list(
                family.tests().iter().map(|&kind| {
                    (
                        kind.words(family).to_owned(),
                        None,
                        kind == draft.kind,
                        cx.listener(move |bar: &mut Self, _: &gpui::ClickEvent, window, cx| {
                            bar.pick_kind(kind, cx);
                            bar.refocus(window, cx);
                        }),
                    )
                }),
                "filter-tests",
                palette,
            ),
        })
    }

    /// The column's commonest values, from the server's statistics, to
    /// pick from.
    fn common_values(
        draft: &Draft,
        column: &str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        draft
            .common
            .as_ref()
            .filter(|values| !values.is_empty() && draft.kind.takes_value())
            .filter(|_| draft.kind != TestKind::InLast)
            .map(|values| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(
                        div()
                            .micro()
                            .semibold()
                            .text_color(rgb(palette.muted))
                            .child(format!("{} VALUES (PG_STATS)", column.to_uppercase())),
                    )
                    .child(div().flex().flex_wrap().gap(px(S1)).children(
                        values.iter().enumerate().map(|(i, (value, share))| {
                            let on = draft.chosen.iter().any(|c| c == value)
                                || (draft.kind != TestKind::OneOf
                                    && draft.field.read(cx).text() == &**value);
                            // The click's own copy of the value.
                            let taken = value.clone();
                            div()
                                .id(("filter-common", i))
                                .debug_selector(move || format!("filter-common-{i}"))
                                .h(px(CONTROL - 2.))
                                .px(px(S2))
                                .flex()
                                .items_center()
                                .gap(px(S1))
                                .rounded(px(RADIUS))
                                .border_1()
                                .border_color(rgb(if on { palette.accent } else { palette.border }))
                                .when(on, |d| d.bg(rgb(palette.selection)))
                                .cursor_pointer()
                                .hover(|s| s.bg(rgb(palette.hover)))
                                .body()
                                .child(div().mono().child(value.to_string()))
                                .child(
                                    div()
                                        .caption()
                                        .tabular()
                                        .text_color(rgb(palette.muted))
                                        .child(units::percent(*share)),
                                )
                                .on_click(cx.listener(move |bar, _, window, cx| {
                                    bar.take_value(&taken, cx);
                                    bar.refocus(window, cx);
                                }))
                        }),
                    ))
                    .into_any_element()
            })
    }

    /// What the server's plan says, in a sentence.
    fn plan_note(&self, planned: &Planned, palette: &Palette) -> AnyElement {
        let table_rows = self.table_rows;
        let (text, warn) = match planned {
            Planned::Asking => ("Asking the server for its plan…".to_owned(), false),
            Planned::Refused(why) => (format!("The server can't read this filter: {why}"), true),
            Planned::Ready { plan, took } => match &plan.index {
                Some(index) => (
                    format!(
                        "Uses {index} (EXPLAIN, est. {}, {}).",
                        units::count(plan.rows, "row", "rows"),
                        units::duration(*took)
                    ),
                    false,
                ),
                None if table_rows >= BIG => (
                    format!(
                        "No index helps: the server reads all ~{} rows of the table for it \
                         (EXPLAIN, est. {} pass).",
                        units::grouped(table_rows),
                        units::grouped(plan.rows)
                    ),
                    true,
                ),
                None => (
                    format!(
                        "Reads the whole table, ~{} rows: small enough to be quick \
                         (EXPLAIN, est. {} pass).",
                        units::grouped(table_rows),
                        units::grouped(plan.rows)
                    ),
                    false,
                ),
            },
        };
        div()
            .id("filter-plan")
            .debug_selector(|| "filter-plan".to_owned())
            .caption()
            .text_color(rgb(if warn { palette.warning } else { palette.muted }))
            .child(text)
            .into_any_element()
    }
}

/// The test a family starts at: its likeliest.
fn first_test(family: Family) -> TestKind {
    family.tests().first().copied().unwrap_or(TestKind::Equals)
}

/// The test the editor's choices make, when they are complete: a value
/// where one is needed, a whole number above zero for "in the last".
pub(super) fn test_of(kind: TestKind, text: &str, unit: Unit, chosen: &[Box<str>]) -> Option<Test> {
    let text = text.trim();
    let value = || (!text.is_empty()).then(|| Box::from(text));
    Some(match kind {
        TestKind::Equals => Test::Equals(value()?),
        TestKind::NotEquals => Test::NotEquals(value()?),
        TestKind::Contains => Test::Contains(value()?),
        TestKind::Above => Test::Above(value()?),
        TestKind::Below => Test::Below(value()?),
        TestKind::IsNull => Test::IsNull,
        TestKind::IsNotNull => Test::IsNotNull,
        TestKind::PathEquals => return None,
        TestKind::InLast => Test::InLast {
            amount: text.parse().ok().filter(|n| *n > 0)?,
            unit,
        },
        TestKind::OneOf => {
            // The test's own list: what was chosen, and what is typed.
            let values: Vec<Box<str>> = chosen
                .iter()
                .cloned()
                .chain(value().filter(|v| !chosen.contains(v)))
                .collect();
            if values.is_empty() {
                return None;
            }
            Test::OneOf(values.into())
        }
    })
}

/// A list of choices under the editor's pickers.
fn list<L>(
    items: impl Iterator<Item = (String, Option<String>, bool, L)>,
    id: &'static str,
    palette: &Palette,
) -> AnyElement
where
    L: Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
{
    div()
        .id(id)
        .max_h(px(200.))
        .overflow_y_scroll()
        .py(px(S1))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.border))
        .children(items.enumerate().map(|(i, (label, note, on, listener))| {
            div()
                .id((id, i))
                .debug_selector(move || format!("{id}-{i}"))
                .h(px(26.))
                .px(px(S3))
                .flex()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .when(on, |d| d.bg(rgb(palette.selection)))
                .hover(|s| s.bg(rgb(palette.hover)))
                .child(div().body().mono().child(label))
                .children(note.map(|n| div().caption().text_color(rgb(palette.muted)).child(n)))
                .on_click(listener)
        }))
        .into_any_element()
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
        let palette = self.appearance.palette();
        let chips: Vec<AnyElement> = self
            .filters
            .iter()
            .enumerate()
            .map(|(at, filter)| self.chip(at, filter, palette, cx))
            .collect();
        let editor = self
            .draft
            .as_ref()
            .map(|draft| self.editor(draft, palette, cx));
        div()
            .relative()
            .w_full()
            .flex_none()
            .h(px(TOOLBAR))
            .flex()
            .items_center()
            .gap(px(S2))
            .px(px(S3))
            .border_b_1()
            .border_color(rgb(palette.border))
            .children(chips)
            .child(
                Button::new("filter-add", "Filter")
                    .kind(Kind::Quiet)
                    .icon(Icon::Plus)
                    .small()
                    .render(palette)
                    .debug_selector(|| "filter-add".to_owned())
                    .on_click(cx.listener(|bar, _, window, cx| bar.open(None, None, window, cx))),
            )
            .child(div().flex_1())
            .children(self.estimate_note(palette))
            // Painted after the grid below, which it lies over.
            .children(editor.map(|editor| deferred(editor).with_priority(1)))
    }
}

#[cfg(test)]
#[path = "filters_tests.rs"]
mod tests;
