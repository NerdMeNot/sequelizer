//! There and back: a query or a conversation started from a dashboard
//! remembers which one it was for, and one press puts its answer there and
//! goes back. A question reached from a dashboard offers the same.

use std::rc::Rc;

use gpui::{Context, Div, SharedString, Window, prelude::*};
use sequelizer_engine::Surface;
use sequelizer_engine::question::{Asks, CameFrom};
use sequelizer_sql::{changes_rows, changes_structure, statements};
use sequelizer_store::NewQuestion;

use super::Dashboards;
use super::window::Place;
use crate::assets::Icon;
use crate::shell::came::bar_back;
use crate::shell::questions::{KeptFrom, QuestionsEvent};
use crate::shell::{QueryTab, Shell};
use crate::theme::Palette;
use crate::ui::{Button, Kind};

/// The dashboard something is made for: a kept one, or the one being made
/// just now, which isn't kept yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::shell) struct MadeFor(pub Option<i64>);

impl Dashboards {
    /// What the dashboard is called, while it is there.
    pub(in crate::shell) fn name_for(&self, made_for: MadeFor) -> Option<SharedString> {
        let board = match made_for.0 {
            Some(id) => &self.all().iter().find(|d| d.id == id)?.board,
            None => &self.open.as_ref().filter(|open| open.id.is_none())?.board,
        };
        // Drawn words own their text.
        Some(SharedString::from(board.name.to_string()))
    }

    /// Whether question `id` is on it already.
    pub(in crate::shell) fn is_on(&self, id: i64, made_for: MadeFor) -> bool {
        match made_for.0 {
            Some(board) => self.with_question(id).any(|d| d.id == board),
            None => self
                .open
                .as_ref()
                .is_some_and(|open| open.board.tile_of(id).is_some()),
        }
    }
}

impl QueryTab {
    /// The SQL that can go on a dashboard: one query that only reads, once
    /// it gave rows.
    fn to_put(&self, dialect: sequelizer_engine::Dialect, cx: &gpui::App) -> Option<Box<str>> {
        let text = self.editor.read(cx).text();
        let is_one = statements(dialect, text).len() == 1;
        let reads = !changes_rows(dialect, text) && !changes_structure(dialect, text);
        let ran = self.running.is_none() && self.shown().read(cx).columns().is_some();
        (is_one && reads && ran).then(|| text.trim().trim_end_matches(';').trim_end().into())
    }
}

impl Shell {
    /// "Write a query", on a dashboard: a tab that leads back to it.
    pub(super) fn write_for(
        &mut self,
        made_for: MadeFor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_tab("", window, cx);
        if let Some(tab) = self.tabs.last_mut() {
            tab.made_for = Some(made_for);
        }
    }

    /// "Ask for it", the same: a conversation that leads back.
    pub(super) fn ask_for(
        &mut self,
        made_for: MadeFor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask_about_this(None, window, cx);
        if self.converse_shown() {
            let name = self.dashboards.view.read(cx).name_for(made_for);
            self.assistant.update(cx, |assistant, cx| {
                assistant.set_made_for(name.map(|name| (made_for, name)), cx);
            });
        }
    }

    /// The dashboard being made became `kept`, or was left: what was
    /// started for it follows.
    pub(super) fn new_one_is(&mut self, kept: Option<i64>, cx: &mut Context<Self>) {
        let now = |made_for: MadeFor| match (made_for.0, kept) {
            (None, None) => None,
            (None, kept) => Some(MadeFor(kept)),
            _ => Some(made_for),
        };
        for tab in &mut self.tabs {
            tab.made_for = tab.made_for.and_then(now);
        }
        let asked = self
            .assistant
            .read(cx)
            .made_for()
            .map(|(made_for, _)| *made_for);
        if let Some(asked) = asked {
            let next = now(asked);
            self.name_made_for(next, cx);
        }
    }

    /// The conversation is for this dashboard, by the name it has now;
    /// for none once that is gone.
    pub(super) fn name_made_for(&self, made_for: Option<MadeFor>, cx: &mut Context<Self>) {
        let view = self.dashboards.view.read(cx);
        let next = made_for.and_then(|made_for| Some((made_for, view.name_for(made_for)?)));
        self.assistant
            .update(cx, |assistant, cx| assistant.set_made_for(next, cx));
    }

    /// Question `id` goes on that dashboard, which is then shown with it.
    pub(in crate::shell) fn put_there(
        &mut self,
        id: i64,
        made_for: MadeFor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.returning();
        match made_for.0 {
            Some(board) => self.show_dashboard(board, window, cx),
            None => self.open_dashboards(window, cx),
        }
        // An entity handle is a cheap reference.
        let view = self.dashboards.view.clone();
        view.update(cx, |view, cx| {
            if view.shown() == made_for.0 {
                view.put_question(id, window, cx);
            } else if let Some(board) = made_for.0 {
                // Another is being changed, and says so: it is put on all
                // the same.
                view.put_on(board, id, None, cx);
            }
        });
    }

    /// The dashboard a person came to Questions from.
    pub(in crate::shell) fn questions_come_from(&self) -> Option<MadeFor> {
        (self.surface == Surface::Questions)
            .then(|| self.dashboard_before())
            .flatten()
    }

    /// "Put on Flights", over the query tab in front.
    fn put_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dialect = self.source.dialect;
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let (Some(made_for), Some(sql)) = (tab.made_for, tab.to_put(dialect, cx)) else {
            return;
        };
        if let Some(question) = tab.question.as_ref().filter(|q| !q.changed) {
            let id = question.id;
            tab.made_for = None;
            self.put_there(id, made_for, window, cx);
            return;
        }
        let (suggested, look) = tab.chart.read(cx).to_keep(cx);
        let name = match &tab.title {
            Some(title) => title.to_string(),
            None if suggested.is_empty() => tab.name().to_string(),
            None => suggested,
        };
        let number = tab.number;
        let new = NewQuestion {
            name: name.into(),
            came: CameFrom::Query,
            look,
            asks: Asks {
                sql,
                ..Asks::default()
            },
            ..NewQuestion::default()
        };
        self.questions.view.update(cx, |view, cx| {
            view.save_new(
                new,
                move |view, saved, cx| match saved {
                    Ok(id) => cx.emit(QuestionsEvent::Kept(
                        id,
                        "".into(),
                        KeptFrom::PutQuery {
                            number,
                            on: Place::Back(made_for),
                        },
                    )),
                    Err(reason) => view.trouble(reason),
                },
                cx,
            );
        });
    }

    /// Question `id` is the SQL of the tab of this number, on its way onto
    /// the dashboard it was made for.
    pub(in crate::shell) fn tab_is_question(&mut self, number: u32, id: i64, cx: &gpui::App) {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.number == number) {
            // One that ran as it is has no filters to fill in.
            tab.is_question(id, Rc::default(), cx);
            tab.made_for = None;
        }
    }

    /// The bar over a query tab started for a dashboard.
    pub(in crate::shell) fn made_for_bar(
        &self,
        tab: &QueryTab,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let made_for = tab.made_for?;
        let name = self.dashboards.view.read(cx).name_for(made_for)?;
        let ready = tab.to_put(self.source.dialect, cx).is_some();
        let words = if ready {
            format!("For {name}. Its answer can go on it.")
        } else {
            format!("For {name}. Write one query and run it, then put its answer on.")
        };
        let bar = bar_back(
            Icon::Overview,
            words.into(),
            palette,
            cx,
            move |shell, window, cx| {
                shell.returning();
                match made_for.0 {
                    Some(id) => shell.show_dashboard(id, window, cx),
                    None => shell.open_dashboards(window, cx),
                }
            },
        );
        Some(
            bar.child(
                Button::new("made-for-put", format!("Put on {name}"))
                    .kind(Kind::Primary)
                    .icon(Icon::Plus)
                    .disabled(!ready)
                    .render(palette)
                    .debug_selector(|| "made-for-put".to_owned())
                    .on_click(cx.listener(|shell, _, window, cx| shell.put_tab(window, cx))),
            ),
        )
    }
}
