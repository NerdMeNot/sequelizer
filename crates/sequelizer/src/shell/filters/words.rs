//! Filters said in the person's own words, in the box that finds a
//! column: "unpaid, over 100, last month". Sent only once asked for. What
//! comes back is ordinary filters: applied at once where they say all
//! that was asked and the server reads them well, with Undo beside them;
//! else shown first, with what is wrong. It all happens in the list.

use std::sync::Arc;

use gpui::{
    AnyElement, App, AsyncWindowContext, Context, Div, IntoElement, ParentElement, SharedString,
    Styled, Task, WeakEntity, Window, div, prelude::*, px, rgb,
};
use sequelizer_context::Name;
use sequelizer_engine::filter::{Filter, TestKind};
use sequelizer_sql::narrow;

use super::{Draft, FilterBar, FilterEvent, mark, row};
use crate::ai_switch;
use crate::assets::Icon;
use crate::db::TableSource;
use crate::shell::assistant::Assistant;
use crate::shell::assistant::narrow::{Answered, Said, Stopped, narrowed};
use crate::shell::assistant::view::shimmer;
use crate::theme::Palette;
use crate::theme::size::{HAIR, RADIUS, S1, S2};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, keys_chip};
use crate::units;

/// A table at least this big isn't read whole for words before the person
/// has seen that it would be.
const VAST: u64 = 5_000_000;

/// The words being read, or what came of them.
pub(super) enum Asked {
    Working {
        _task: Option<Task<()>>,
    },
    /// Filters to look at before they are applied.
    Held(Held),
    Stopped(Stopped),
}

pub(super) struct Held {
    filters: Vec<Filter>,
    /// What no filter here can say.
    left_out: Vec<Box<str>>,
    /// Why the server can't read them, or that it would read everything.
    warning: Option<SharedString>,
    /// The server refused them: they can't be applied.
    refused: bool,
}

impl Held {
    pub(super) const fn may_apply(&self) -> bool {
        !self.filters.is_empty() && !self.refused
    }
}

impl FilterBar {
    /// Whether words can be asked about here.
    pub(super) fn takes_words(&self, cx: &App) -> bool {
        self.connection.is_some() && ai_switch::on(self.saved, cx)
    }

    /// Asks for what is typed as filters.
    pub(super) fn ask(&mut self, cx: &mut Context<Self>) {
        if !self.takes_words(cx) {
            return;
        }
        let Some(draft) = self.draft.as_mut() else {
            return;
        };
        if draft.find.read(cx).text().trim().is_empty()
            || matches!(draft.asked, Some(Asked::Working { .. }))
        {
            return;
        }
        draft.asked = Some(Asked::Working { _task: None });
        cx.emit(FilterEvent::Ask);
        cx.notify();
    }

    /// Ends what is being asked: AI was turned off.
    pub(in crate::shell) fn stop_asking(&mut self, cx: &mut Context<Self>) {
        if let Some(draft) = self.draft.as_mut() {
            draft.asked = None;
        }
        cx.notify();
    }

    /// Has `assistant` read the words typed, for [`FilterEvent::Ask`].
    pub(in crate::shell) fn answered_by(
        &mut self,
        assistant: WeakEntity<Assistant>,
        window: &Window,
        cx: &Context<Self>,
    ) {
        let (Some(draft), Some(table)) = (self.draft.as_mut(), self.table.as_ref()) else {
            return;
        };
        let said = Said {
            table: Name::new(&table.schema, &table.name),
            // The question's own copies.
            columns: self.columns.clone(),
            words: draft.find.read(cx).text().trim().into(),
        };
        // Dropped, and so stopped, as the words change or the list closes.
        let task = cx.spawn_in(window, async move |bar, cx| {
            let answered = narrowed(&assistant, &said, cx).await;
            Self::settle(&bar, answered, cx).await;
        });
        draft.asked = Some(Asked::Working { _task: Some(task) });
    }

    /// Applies what came back, or holds it for the person to look at.
    async fn settle(
        bar: &WeakEntity<Self>,
        answered: Result<Answered, Stopped>,
        cx: &mut AsyncWindowContext,
    ) {
        let Answered { found, unsure } = match answered {
            Ok(answered) => answered,
            Err(stopped) => {
                bar.update(cx, |bar, cx| bar.set_asked(Asked::Stopped(stopped), cx))
                    // The table was closed meanwhile.
                    .ok();
                return;
            }
        };
        let planning = bar.update(cx, |bar, _| {
            let filters = narrow::joined(&bar.filters, found.filters);
            // A copy for the plan's table: these go to the bar.
            let planned = bar.planned_with(filters.clone());
            (filters, planned.zip(bar.connection.clone()), bar.table_rows)
        });
        let Ok((filters, planning, table_rows)) = planning else {
            return;
        };
        let (warning, refused) = match planning {
            Some((planned, connection)) if !filters.is_empty() => {
                match connection.plan_rows(&planned).await {
                    Ok(plan) if plan.index.is_none() && table_rows >= VAST => {
                        let rows = units::compact(table_rows);
                        let said = format!("No index: reads all {rows} rows");
                        (Some(said.into()), false)
                    }
                    Ok(_) => (None, false),
                    Err(error) => (Some(error.to_string().into()), true),
                }
            }
            _ => (None, false),
        };
        bar.update_in(cx, |bar, window, cx| {
            // Nothing new, unless there is one to pick a value for.
            let says_nothing = filters == bar.filters && unsure.is_none();
            if warning.is_some() || !found.left_out.is_empty() || says_nothing {
                let filters = if says_nothing { Vec::new() } else { filters };
                let left = unsure.iter().map(|filter| filter.describe().into());
                let held = Held {
                    filters,
                    left_out: found.left_out.into_iter().chain(left).collect(),
                    warning,
                    refused,
                };
                bar.set_asked(Asked::Held(held), cx);
                return;
            }
            if filters != bar.filters {
                bar.take(filters, cx);
            }
            if let Some(unsure) = unsure {
                bar.open_on(&unsure, window, cx);
            }
        })
        .ok();
    }

    fn set_asked(&mut self, asked: Asked, cx: &mut Context<Self>) {
        if let Some(draft) = self.draft.as_mut() {
            draft.asked = Some(asked);
        }
        cx.notify();
    }

    fn planned_with(&self, filters: Vec<Filter>) -> Option<Arc<TableSource>> {
        let table = self.table.as_ref()?;
        Some(Arc::new(TableSource {
            filters: filters.into(),
            // The plan's own table: the same one with these filters.
            ..TableSource::clone(table)
        }))
    }

    /// The bar's filters are `filters` from now on; Undo has those before.
    fn take(&mut self, filters: Vec<Filter>, cx: &mut Context<Self>) {
        let before = std::mem::replace(&mut self.filters, filters);
        self.draft = None;
        self.changed(cx);
        self.before = Some(before);
    }

    /// Applies the filters held to be looked at.
    pub(super) fn apply_held(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.as_mut() else {
            return;
        };
        if !matches!(&draft.asked, Some(Asked::Held(held)) if held.may_apply()) {
            return;
        }
        if let Some(Asked::Held(held)) = draft.asked.take() {
            self.take(held.filters, cx);
        }
    }

    /// Back to the filters before the words were asked about.
    fn undo(&mut self, cx: &mut Context<Self>) {
        if let Some(before) = self.before.take() {
            self.filters = before;
            self.draft = None;
            self.changed(cx);
        }
    }

    /// Opens the list on `filter`'s column with its values, none of which
    /// is the one said: the person picks which was meant.
    fn open_on(&mut self, filter: &Filter, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.columns.iter().position(|(n, _)| *n == filter.column);
        let undo = self.before.take();
        self.open(None, at, window, cx);
        self.before = undo;
        let kind = match filter.test.kind() {
            // "is" takes several values itself.
            TestKind::OneOf => TestKind::Equals,
            kind => kind,
        };
        self.pick_kind(kind, cx);
        if let Some(draft) = self.draft.as_mut() {
            let said = narrow::wanted(&filter.test).join(", ");
            draft.note = Some(format!("None of these is “{said}”. Which is meant?").into());
        }
    }

    /// What is typed, for a conversation, which can say what no filter can;
    /// the list closes.
    pub(in crate::shell) fn hand_over(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let draft = self.draft.take()?;
        cx.notify();
        Some(draft.find.read(cx).text().trim().to_owned())
    }

    /// "Ask in Converse", where the words are more than a filter.
    pub(super) fn converse_button(
        draft: &Draft,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        draft.holds().filter(|held| !held.left_out.is_empty())?;
        Some(
            Button::new("filter-converse", "Ask in Converse")
                .kind(Kind::Quiet)
                .small()
                .render(palette)
                .debug_selector(|| "filter-converse".to_owned())
                .on_click(cx.listener(|_, _, _, cx| cx.emit(FilterEvent::Converse))),
        )
    }

    // ---- Drawing ----

    /// "Filter by “unpaid, over 100”": asks, when pressed or by ↵.
    pub(super) fn words_row(
        &self,
        typed: &str,
        by_return: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if typed.is_empty() || !self.takes_words(cx) {
            return None;
        }
        Some(
            row()
                .id("filter-words")
                .debug_selector(|| "filter-words".to_owned())
                .rounded(px(RADIUS))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(palette.hover)))
                .child(mark(Some(Icon::Chat), palette.muted))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(format!("Filter by “{typed}”")),
                )
                .when(by_return, |d| d.child(keys_chip("↵", palette, false)))
                .on_click(cx.listener(|bar, _, _, cx| bar.ask(cx)))
                .into_any_element(),
        )
    }

    /// What stands where the columns do while words are read, and after.
    pub(super) fn asked_view(asked: &Asked, palette: &Palette) -> AnyElement {
        let list = div()
            .debug_selector(|| "filter-asked".to_owned())
            .p(px(S1))
            .flex()
            .flex_col();
        match asked {
            Asked::Working { .. } => list
                .child(
                    row()
                        .child(mark(Some(Icon::Chat), palette.muted))
                        .child(shimmer("filter-working", "Reading your words…", palette)),
                )
                .into_any_element(),
            Asked::Held(held) => Self::held_view(list, held, palette).into_any_element(),
            Asked::Stopped(Stopped::Unset(unset)) => list
                .child(words(unset.said(), palette.muted))
                .child(row().child(unset.button(Kind::Secondary, palette)))
                .into_any_element(),
            Asked::Stopped(Stopped::Trouble(trouble, page)) => {
                let page = *page;
                list.child(words(trouble.said.to_string(), palette.warning))
                    .when(!trouble.fix.is_empty(), |d| {
                        d.child(words(trouble.fix.to_string(), palette.muted))
                    })
                    .children(page.map(|page| {
                        row().child(
                            Button::new("filter-settings", "Open Settings")
                                .small()
                                .render(palette)
                                .on_click(move |_, _, cx| {
                                    crate::windows::show_settings(page, cx);
                                }),
                        )
                    }))
                    .into_any_element()
            }
        }
    }

    fn held_view(list: Div, held: &Held, palette: &Palette) -> Div {
        let filters = held.filters.iter().map(|filter| {
            row()
                .child(mark(Some(Icon::Check), palette.accent))
                .child(div().flex_1().min_w_0().truncate().child(filter.describe()))
        });
        list.children(filters)
            .when(!held.left_out.is_empty(), |d| {
                let said = format!("No filter here can say: {}", held.left_out.join("; "));
                d.child(
                    words(said, palette.warning).debug_selector(|| "filter-left-out".to_owned()),
                )
            })
            .when(held.filters.is_empty() && held.left_out.is_empty(), |d| {
                d.child(words(
                    "The rows are already held to that.".to_owned(),
                    palette.muted,
                ))
            })
            .children(
                held.warning
                    .as_ref()
                    .map(|why| words(why.to_string(), palette.warning)),
            )
    }

    /// Takes back the filters the words made, all at once.
    pub(super) fn undo_button(
        &self,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        self.before.as_ref()?;
        Some(
            Button::new("filter-undo", "Undo")
                .kind(Kind::Quiet)
                .small()
                .render(palette)
                .debug_selector(|| "filter-undo".to_owned())
                .on_click(cx.listener(|bar, _, _, cx| bar.undo(cx))),
        )
    }
}

impl Draft {
    /// What the words became, waiting for Apply.
    pub(super) const fn holds(&self) -> Option<&Held> {
        match &self.asked {
            Some(Asked::Held(held)) => Some(held),
            _ => None,
        }
    }
}

/// A line of words in the list.
fn words(said: String, ink: u32) -> Div {
    div()
        .px(px(S2))
        .py(px(S1 + HAIR))
        .small()
        .text_color(rgb(ink))
        .child(said)
}
