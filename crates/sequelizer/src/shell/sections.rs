//! The window's sections: the rail that names them, and the list beside
//! what each one shows. Which section is in front isn't kept anywhere: a
//! tab belongs to Explorer (an object) or Query (SQL), so the tab in
//! front says it, unless one of the full pages covers the tabs.

use gpui::{
    Action, AnyElement, Context, Div, InteractiveElement as _, IntoElement as _,
    ParentElement as _, Stateful, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px, rgb,
};

use super::{
    HistoryPreview, QueryTab, Shell, ShowConverse, ShowDashboards, ShowMonitor, ShowOptimise,
    ShowQuestions,
};
use crate::assets::Icon;
use crate::connect::engine_mark;
use crate::theme::Palette;
use crate::theme::size::{HAIR, ICON, ICON_RAIL, LIST, RADIUS, RAIL, S1, S2, S3, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::{button_shadow, dot, icon, segmented, tip};

/// A section of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Section {
    /// The database's objects: the explorer, and what is opened from it.
    Explorer,
    /// SQL: the query tabs, beside what was saved and what was run.
    Query,
    Converse,
    Dashboards,
    Questions,
    Optimise,
    /// In Optimise's place, on a lake.
    Lake,
    Monitor,
}

/// Which of Query's lists is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QueryList {
    Saved,
    History,
}

/// The rail's engine mark.
const MARK: f32 = 28.;

impl QueryTab {
    /// The section the tab belongs to.
    pub(super) const fn section(&self) -> Section {
        if self.object.is_some() || self.waiting.is_some() {
            Section::Explorer
        } else {
            Section::Query
        }
    }
}

impl Shell {
    /// The section in front.
    pub(super) fn section(&self) -> Section {
        if self.converse_shown() {
            Section::Converse
        } else if self.dashboards_shown() {
            Section::Dashboards
        } else if self.questions_shown() {
            Section::Questions
        } else if self.optimise_shown() {
            Section::Optimise
        } else if self.monitor_shown() {
            Section::Monitor
        } else if self.lake_shown() {
            Section::Lake
        } else {
            self.active_tab().map_or(Section::Query, QueryTab::section)
        }
    }

    /// The tabs of `section`, by their index among all of them.
    pub(super) fn tabs_of(&self, section: Section) -> impl Iterator<Item = (usize, &QueryTab)> {
        self.tabs
            .iter()
            .enumerate()
            .filter(move |(_, tab)| tab.section() == section)
    }

    /// The tab `steps` along from the one in front, among those shown
    /// beside it, round and round.
    pub(super) fn tab_along(&self, steps: isize) -> usize {
        let beside: Vec<usize> = self.tabs_of(self.work()).map(|(index, _)| index).collect();
        let along = beside
            .iter()
            .position(|&index| index == self.active)
            .and_then(|at| at.checked_add_signed(steps.rem_euclid(beside.len().cast_signed())))
            .and_then(|at| beside.get(at % beside.len()));
        along.copied().unwrap_or(self.active)
    }

    /// Explorer or Query: whichever the tab in front belongs to, covered
    /// or not.
    fn work(&self) -> Section {
        self.active_tab().map_or(Section::Query, QueryTab::section)
    }

    /// Shows Explorer or Query as it was left: the tab
    /// seen last, or its first page when it has none. Pressed again, it hides
    /// or shows the list, as ⌘B does.
    pub(super) fn show_section(
        &mut self,
        section: Section,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.section() == section {
            self.list_open = !self.list_open;
            cx.notify();
            return;
        }
        let last_seen = self.tabs_of(section).max_by_key(|(_, tab)| tab.seen);
        match last_seen.map(|(index, _)| index) {
            Some(index) => self.show_tab(index, window, cx),
            None if section == Section::Explorer => self.show_page(window, cx),
            None => self.new_tab("", window, cx),
        }
    }

    /// Shows Explorer or Query, from its key: nothing changes when it is
    /// in front already.
    pub(super) fn go_to_section(
        &mut self,
        section: Section,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.section() != section {
            self.show_section(section, window, cx);
        }
    }

    /// Shows one of Query's lists, going to Query for it.
    pub(super) fn show_query_list(
        &mut self,
        list: QueryList,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.query_list = list;
        self.list_open = true;
        if self.section() != Section::Query {
            self.show_section(Section::Query, window, cx);
        }
        match list {
            QueryList::History => self.load_history(cx),
            QueryList::Saved => self.preview.update(cx, HistoryPreview::close),
        }
        cx.notify();
    }

    /// Whether History is in view, to be read again as statements run.
    pub(super) fn history_shown(&self) -> bool {
        self.list_open && self.query_list == QueryList::History && self.section() == Section::Query
    }

    /// The rail: the engine's mark, the sections, and Settings at its foot.
    pub(super) fn rail(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let front = self.section();
        let work = |section, id, (which, label), said, keys| {
            item(id, which, label, front == section, palette)
                .tooltip(tip(said, Some(keys)))
                .on_click(cx.listener(move |shell, _, window, cx| {
                    shell.show_section(section, window, cx);
                }))
        };
        // A section that covers the tabs, by the action that shows it.
        let page = |section, id, (which, label), said, keys, action: fn() -> Box<dyn Action>| {
            item(id, which, label, front == section, palette)
                .tooltip(tip(said, Some(keys)))
                .on_click(move |_, window, cx| window.dispatch_action(action(), cx))
        };
        div()
            .w(px(RAIL))
            .flex_none()
            .h_full()
            .py(px(S2))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(S1))
            .bg(rgb(palette.rail))
            .border_r_1()
            .border_color(rgb(palette.border))
            .child(self.rail_mark(palette, cx))
            .child(work(
                Section::Explorer,
                "rail-explorer",
                (Icon::Table, "Explorer"),
                "Explorer: the database's tables and everything in it",
                "⌘1",
            ))
            .child(work(
                Section::Query,
                "rail-query",
                (Icon::Code, "Query"),
                "Query: write and run SQL",
                "⌘2",
            ))
            .children(self.ai_on(cx).then(|| {
                page(
                    Section::Converse,
                    "rail-converse",
                    (Icon::Chat, "Converse"),
                    "Converse: ask about this database",
                    "⌘3",
                    || Box::new(ShowConverse),
                )
            }))
            .child(page(
                Section::Dashboards,
                "rail-dashboards",
                (Icon::Overview, "Dashboards"),
                "Dashboards: questions side by side",
                "⌘4",
                || Box::new(ShowDashboards),
            ))
            .child(page(
                Section::Questions,
                "rail-questions",
                (Icon::Question, "Questions"),
                "Questions: queries worth keeping",
                "⌘5",
                || Box::new(ShowQuestions),
            ))
            .children(self.can().statement_stats.then(|| {
                page(
                    Section::Optimise,
                    "rail-optimise",
                    (Icon::Gauge, "Optimise"),
                    "Optimise: what is slow, and what to do about it",
                    "⌘6",
                    || Box::new(ShowOptimise),
                )
            }))
            .children(
                self.can()
                    .snapshots
                    .then(|| self.rail_lake(front == Section::Lake, palette)),
            )
            .children(
                self.can()
                    .has_monitor()
                    .then(|| self.rail_monitor(front == Section::Monitor, palette)),
            )
            .child(div().flex_1())
            .child(rail_settings(palette))
    }

    /// Which engine this is, at a glance; pressed, the database's own page.
    fn rail_mark(&self, palette: &Palette, cx: &Context<Self>) -> Stateful<Div> {
        div()
            .id("rail-mark")
            .size(px(MARK + S3))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(RADIUS))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette.rail_hover)))
            .child(engine_mark(self.engine(), MARK, palette))
            .tooltip(tip("This database's own page", None))
            .on_click(cx.listener(|shell, _, window, cx| shell.show_page(window, cx)))
    }

    /// Lake, with a dot while its catalog's server needs a person.
    fn rail_lake(&self, front: bool, palette: &Palette) -> Stateful<Div> {
        let trouble = self.trouble();
        item("rail-lake", Icon::Stack, "Lake", front, palette)
            .relative()
            .children(trouble.is_some().then(|| rail_trouble(palette)))
            .tooltip(tip(
                trouble.map_or_else(
                    || "Lake: every change to it, and its upkeep".to_owned(),
                    |said| format!("The catalog: {said}"),
                ),
                Some("⌘6"),
            ))
            .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowOptimise), cx))
    }

    /// Monitor, with a dot while something on the server needs a person.
    fn rail_monitor(&self, front: bool, palette: &Palette) -> Stateful<Div> {
        let trouble = self.trouble();
        item("rail-monitor", Icon::Pulse, "Monitor", front, palette)
            .relative()
            .children(trouble.is_some().then(|| rail_trouble(palette)))
            .tooltip(tip(
                trouble.unwrap_or_else(|| "Monitor: what the server is doing now".to_owned()),
                Some("⌘7"),
            ))
            .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowMonitor), cx))
    }

    /// The list beside the section in front.
    pub(super) fn list(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .w(px(LIST))
            .flex_none()
            .h_full()
            .bg(rgb(palette.tree))
            .border_r_1()
            .border_color(rgb(palette.line))
            .map(|list| {
                if self.section() == Section::Explorer {
                    // Entity handles are cheap references.
                    list.child(self.explorer.clone())
                } else {
                    list.flex()
                        .flex_col()
                        .child(self.query_lists(palette, cx))
                        .child(div().flex_1().min_h_0().child(self.query_list_shown()))
                }
            })
    }

    fn query_list_shown(&self) -> AnyElement {
        // Entity handles are cheap references.
        match self.query_list {
            QueryList::Saved => self.saved_sql.clone().into_any_element(),
            QueryList::History => self.history.clone().into_any_element(),
        }
    }

    /// Saved or History, over Query's list.
    fn query_lists(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let choices = [
            (QueryList::Saved, "Saved", None),
            (QueryList::History, "History", None),
        ];
        div()
            .flex_none()
            .flex()
            .px(px(S2))
            .pt(px(S3))
            .pb(px(S1))
            .child(segmented(
                palette,
                "query-lists",
                choices,
                self.query_list,
                cx,
                Self::show_query_list,
            ))
    }
}

fn rail_settings(palette: &Palette) -> Stateful<Div> {
    item("rail-settings", Icon::Gear, "Settings", false, palette)
        .tooltip(tip("Settings", Some("⌘,")))
        .on_click(|_, window, cx| {
            window.dispatch_action(Box::new(crate::ShowSettings), cx);
        })
}

/// The dot over an icon's corner: nothing moves as it comes.
fn rail_trouble(palette: &Palette) -> Div {
    div()
        .debug_selector(|| "rail-trouble".to_owned())
        .absolute()
        .top(px(S1))
        .right(px(S2))
        .child(dot(palette.amber, 8.))
}

/// A section on the rail: its icon over its name, on a raised card while
/// it is in front.
fn item(
    id: &'static str,
    which: Icon,
    label: &'static str,
    front: bool,
    palette: &Palette,
) -> Stateful<Div> {
    let ink = if front {
        palette.work_text
    } else {
        palette.muted
    };
    let hover = palette.rail_hover;
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .w(px(RAIL - 2. * S1))
        .h(px(50.))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(HAIR))
        .rounded(px(RADIUS))
        .cursor_pointer()
        .micro()
        .text_color(rgb(ink))
        .map(|d| {
            if front {
                d.medium()
                    .bg(rgb(palette.raised))
                    .shadow(button_shadow(palette))
            } else {
                d.hover(move |s| s.bg(rgb(hover)))
            }
        })
        .child(icon(which, ICON_RAIL, ink))
        .child(label)
}

/// ⌘O's way in, in the title bar.
pub(super) fn go_to_anything(palette: &Palette, cx: &Context<Shell>) -> Stateful<Div> {
    div()
        .id("go-to-object")
        .debug_selector(|| "go-to-object".to_owned())
        .h(px(26.))
        .px(px(S2))
        .flex()
        .items_center()
        .gap(px(TIGHT))
        .rounded(px(RADIUS))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(palette.rail_hover)))
        .small()
        .text_color(rgb(palette.muted))
        .child(icon(Icon::Search, ICON - 1., palette.muted))
        .child("Go to anything ⌘O")
        .on_click(cx.listener(|shell, _, window, cx| shell.go_to_object("", window, cx)))
}
