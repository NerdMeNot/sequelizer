//! Optimise in its window: the section's hold, what its events do, and
//! the query tabs its SQL is opened in.

use std::time::Duration;

use gpui::{
    AnyElement, Context, Div, Entity, Focusable as _, SharedString, Subscription, Window, div,
    prelude::*, px, rgb,
};
use sequelizer_engine::Surface;
use sequelizer_engine::optimise::{Made, time_said};
use sequelizer_store::Scope;

use super::check::{CheckEvent, CheckView};
use super::{ForQuery, Optimise, OptimiseEvent};
use crate::assets::Icon;
use crate::local::Local;
use crate::shell::assistant::Slow;
use crate::shell::assistant::about::{About, Origin};
use crate::shell::questions::Faster;
use crate::shell::{Panel, QueryTab, Shell, came};
use crate::theme::Palette;
use crate::theme::size::{S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon};
use crate::units::clock;

/// The section, kept while other sections are shown.
pub(in crate::shell) struct OptimiseHold {
    pub view: Entity<Optimise>,
    /// The conversation whose slow answer or link led here, until gone
    /// back to.
    pub came: Option<came::CameFrom>,
    _events: Subscription,
}

impl OptimiseHold {
    pub(in crate::shell) fn new(
        questions: &crate::shell::questions::window::QuestionsHold,
        window: &Window,
        cx: &mut Context<Shell>,
    ) -> Self {
        let reader = questions.reader();
        let view = cx.new(|cx| Optimise::new(reader, window, cx));
        let events = cx.subscribe_in(&view, window, Shell::on_optimise);
        Self {
            view,
            came: None,
            _events: events,
        }
    }
}

/// What a query tab knows of the finding its SQL came from.
pub(in crate::shell) struct FromOptimise {
    key: Option<String>,
    note: SharedString,
    /// The change its SQL makes, and how many of its statements are
    /// still to run.
    makes: Option<Made>,
    left: usize,
    /// It writes this finding's query another way.
    rewrites: Option<String>,
    /// Once it has run: when, as the clock says, and how long it took.
    ran: Option<(SharedString, Duration)>,
}

/// The first word of a statement, past its comments: "CREATE".
fn verb(sql: &str) -> Option<&str> {
    let line = sql
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("--"))?;
    line.split_whitespace().next()
}

/// How many statements `sql` has that begin as `verb` does.
fn statements(sql: &str, verb: &str) -> usize {
    sql.lines()
        .filter(|line| line.split_whitespace().next() == Some(verb))
        .count()
}

impl FromOptimise {
    fn new(opened: ForQuery) -> Self {
        let left = verb(&opened.sql).map_or(0, |verb| statements(&opened.sql, verb));
        let made = opened.makes.as_ref().map(|made| made.key.to_string());
        // The tab writes the query; the way back is to its finding.
        let rewrites = opened.rewrites;
        Self {
            key: made.or_else(|| rewrites.clone()),
            note: opened.note,
            makes: opened.makes,
            left,
            rewrites,
            ran: None,
        }
    }

    /// Whether it writes a query another way, to be compared.
    pub(in crate::shell) const fn compares(&self) -> bool {
        self.rewrites.is_some()
    }

    /// `sql` ran: whether that was the last of the change.
    fn ran(&mut self, sql: &str) -> bool {
        let does = self.makes.as_ref().map(|made| &*made.title);
        let wanted = match does.and_then(|title| title.split_whitespace().next()) {
            Some("Index") => "CREATE",
            Some("Drop") => "DROP",
            Some("Vacuum") => "VACUUM",
            _ => return false,
        };
        let is = verb(sql).is_some_and(|verb| verb.eq_ignore_ascii_case(wanted));
        self.left = self.left.saturating_sub(usize::from(is));
        is && self.left == 0
    }
}

impl Shell {
    pub(in crate::shell) fn optimise_shown(&self) -> bool {
        self.surface == Surface::Optimise
    }

    /// Shows Optimise, as it was left; read again if that was a while ago.
    pub(in crate::shell) fn open_optimise(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.surface = Surface::Optimise;
        let view = &self.optimise.view;
        view.update(cx, Optimise::read_if_old);
        view.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Tells Optimise which server the window is on.
    pub(in crate::shell) fn place_optimise(&self, cx: &mut Context<Self>) {
        let Some(place) = self.place_here() else {
            return;
        };
        let Some(target) = self.target_here(&place.connection) else {
            return;
        };
        // As Health names its readings, which are read here too.
        let server = format!(
            "{}@{}:{}/{}",
            place.connection.user(),
            target.host,
            target.port,
            target.database
        );
        let shown = self.optimise_shown();
        self.optimise.view.update(cx, |view, cx| {
            view.set_place(place, server.into(), cx);
            if shown {
                view.read_if_old(cx);
            }
        });
    }

    fn on_optimise(
        &mut self,
        _: &Entity<Optimise>,
        event: &OptimiseEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            OptimiseEvent::Open(opened) => {
                // The tab's own: the event goes once everyone heard it.
                self.open_from_optimise(ForQuery::clone(opened), window, cx);
            }
            OptimiseEvent::Ask(title, sql) => {
                // A cheap shared string.
                self.ask_about_this(
                    About::new(title.clone(), Origin::Query(None), sql),
                    window,
                    cx,
                );
            }
            OptimiseEvent::Faster(key) => {
                let view = &self.optimise.view;
                let Some((sent, written)) = view.read(cx).both_ways(key) else {
                    return;
                };
                // Each its own: the answer comes later.
                let (view, key, taken) = (view.downgrade(), key.clone(), written.clone());
                self.questions.view.update(cx, |questions, cx| {
                    let then = move |question, cx: &mut Context<_>| {
                        view.update(cx, |view, cx| view.asked_by(&key, &taken, question, cx))
                            // The window closed meanwhile.
                            .ok();
                    };
                    questions.asking(sent, written, then, cx);
                });
            }
            OptimiseEvent::Use(question, key, said) => {
                // The event goes once everyone heard it.
                self.use_in_question(Faster::clone(question), key, said, window, cx);
            }
            OptimiseEvent::Tried { on, sql, outcome } => match on {
                Some(on) => {
                    // Copied into the job: the store's thread outlives this.
                    let (label, database) = (on.name.clone(), on.database.clone());
                    let (sql, outcome) = (sql.clone(), outcome.clone());
                    cx.global::<Local>().send(move |store| {
                        let entry = sequelizer_store::Audit {
                            scope: Scope {
                                connection: &label,
                                database: &database,
                            },
                            actor: sequelizer_store::Actor::Person,
                            surface: Surface::Optimise,
                            sql: &sql,
                            question: None,
                            approved_by: None,
                            outcome: &outcome,
                        };
                        // The trial is over: a failed write can't undo it.
                        let done = store.audit(&entry);
                        store.noted(done);
                    });
                }
                None => self.audit(sql, outcome, Surface::Optimise, cx),
            },
        }
    }

    fn open_from_optimise(
        &mut self,
        opened: ForQuery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_tab(&opened.sql, window, cx);
        let table = opened.table.clone(); // looked up while the tab holds the rest
        let Some(tab) = self.tabs.last_mut() else {
            return;
        };
        let number = tab.number;
        tab.title = Some(opened.title.clone()); // a cheap shared string
        tab.from = Some(Box::new(FromOptimise::new(opened)));
        if let Some((table, connection)) = table.zip(self.link.connection()) {
            let asking = connection.owner_of(&table);
            cx.spawn(async move |shell, cx| {
                // Not known, the note stays as it was.
                let Ok(owner) = asking.await else {
                    return;
                };
                let Some(whose) = owner.owner else {
                    return;
                };
                let acting = owner.acting;
                let said = if whose == acting {
                    format!("{acting} owns {table}, so it may run this.")
                } else {
                    format!("{whose} owns {table}: signed in as {acting}, this may be refused.")
                };
                shell
                    .update(cx, |shell, cx| {
                        let tab = shell.tabs.iter_mut().find(|tab| tab.number == number);
                        if let Some(from) = tab.and_then(|tab| tab.from.as_mut()) {
                            from.note = format!("{said}\n{}", from.note).into();
                            cx.notify();
                        }
                    })
                    // The window closed meanwhile.
                    .ok();
            })
            .detach();
        }
        cx.notify();
    }

    /// A statement of tab `number` ran: if that was the last of a change
    /// from Optimise, it is made.
    pub(in crate::shell) fn ran_for_optimise(
        &mut self,
        number: u32,
        sql: &str,
        took: Duration,
        cx: &mut Context<Self>,
    ) {
        let tab = self.tabs.iter_mut().find(|tab| tab.number == number);
        let Some(from) = tab.and_then(|tab| tab.from.as_mut()) else {
            return;
        };
        if !from.ran(sql) {
            return;
        }
        let Some(made) = from.makes.take() else {
            return;
        };
        let at = super::now();
        from.ran = Some((SharedString::default(), took));
        let asking = cx
            .global::<Local>()
            .ask(move |store| store.local_offset().unwrap_or(0));
        cx.spawn(async move |shell, cx| {
            let offset = asking.await.unwrap_or(0);
            shell
                .update(cx, |shell, cx| {
                    let tab = shell.tabs.iter_mut().find(|tab| tab.number == number);
                    if let Some((said, _)) = tab
                        .and_then(|tab| tab.from.as_mut())
                        .and_then(|from| from.ran.as_mut())
                    {
                        *said = clock(at + offset).into();
                        cx.notify();
                    }
                })
                // The window closed meanwhile.
                .ok();
        })
        .detach();
        self.optimise
            .view
            .update(cx, |view, cx| view.made(Made { at, ..made }, cx));
    }

    /// Whether a conversation's slow answer could be faster.
    pub(in crate::shell) fn open_slow(
        &mut self,
        slow: &Slow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.optimise.came = self.came_from(None, cx);
        self.open_optimise(window, cx);
        // The page's own.
        let slow = slow.clone();
        self.optimise
            .view
            .update(cx, |view, cx| view.look_at(slow, cx));
    }

    /// Optimise is the server's again once the answer has gone back.
    fn leave_slow(&self, cx: &mut Context<Self>) {
        self.optimise
            .view
            .update(cx, |view, cx| view.show(super::Page::ToDo, cx));
    }

    /// Back to the conversation whose answer was looked into.
    pub(in crate::shell) fn back_from_slow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(came) = self.optimise.came.take() {
            self.leave_slow(cx);
            self.back_to(&came, window, cx);
        }
    }

    /// The bar over what a conversation led to: the way back, and once
    /// there is a faster query with the same rows, back with it.
    pub(in crate::shell) fn slow_bar(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let came = self.optimise.came.as_ref()?;
        let view = self.optimise.view.read(cx);
        let bar = self.way_back(came, palette, cx, Self::back_from_slow)?;
        let take = view.faster().map(|_| {
            Button::new("use-faster", "Use it in the conversation")
                .kind(Kind::Primary)
                .render(palette)
                .debug_selector(|| "use-faster".to_owned())
                .on_click(cx.listener(|shell, _, window, cx| {
                    let faster = shell.optimise.view.read(cx).faster();
                    // The conversation's own.
                    let faster = faster.map(|(before, after)| (before.into(), after.into()));
                    let Some(((before, after), came)) = faster.zip(shell.optimise.came.take())
                    else {
                        return;
                    };
                    shell.leave_slow(cx);
                    shell.back_to(&came, window, cx);
                    shell
                        .assistant
                        .update(cx, |assistant, cx| assistant.use_faster(before, after, cx));
                }))
        });
        Some(bar.children(take))
    }

    /// The bar over a tab whose SQL came from Optimise.
    pub(in crate::shell) fn optimise_bar(
        &self,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let from = self.active_tab()?.from.as_ref()?;
        let said = match &from.ran {
            Some((at, _)) if !at.is_empty() => format!("From Optimise. Made at {at}."),
            Some(_) => "From Optimise. Made just now.".to_owned(),
            None => "From Optimise. Nothing has run.".to_owned(),
        };
        Some(came::bar_back(
            Icon::Gauge,
            said.into(),
            palette,
            cx,
            Self::back_to_optimise,
        ))
    }

    /// Shows finding `key` again, from where it led.
    pub(in crate::shell) fn back_to_finding(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.returning();
        self.open_optimise(window, cx);
        self.optimise
            .view
            .update(cx, |view, cx| view.show_finding(key, cx));
    }

    pub(in crate::shell) fn back_to_optimise(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from = self.active_tab().and_then(|tab| tab.from.as_ref());
        let made = from.is_some_and(|from| from.ran.is_some());
        let key = from.and_then(|from| from.key.clone()); // looked up as it is shown
        self.returning();
        self.open_optimise(window, cx);
        self.optimise.view.update(cx, |view, cx| match key {
            Some(key) if !made => view.show_finding(&key, cx),
            Some(_) => view.show(super::Page::Done, cx),
            None => {}
        });
    }

    /// Under the editor in place of rows: what a change's SQL does before
    /// it is run, and that it is made after; and a query looked into.
    pub(in crate::shell) fn optimise_under(
        &self,
        tab: &QueryTab,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if tab.panel == Panel::Check {
            let rewrites = tab.from.as_ref().and_then(|from| from.rewrites.as_ref());
            if let Some(key) = rewrites {
                let view = &self.optimise.view;
                return view.read(cx).compared_panel(key, view.downgrade(), palette);
            }
            // An entity handle is a cheap reference.
            let (check, _) = tab.check.as_ref()?;
            return Some(check.clone().into_any_element());
        }
        let from = tab.from.as_ref()?;
        if let Some((_, took)) = &from.ran {
            return Some(made_here(*took, palette, cx));
        }
        if Self::has_results(tab, cx) {
            return None;
        }
        let lines = from.note.lines().map(|line| div().child(line.to_owned()));
        Some(
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(S1))
                .bg(rgb(palette.work))
                .text_color(rgb(palette.muted))
                .children(lines)
                .into_any_element(),
        )
    }

    /// Optimise in the run bar: looks into the statement at the cursor;
    /// in a tab that writes a query another way, Compare.
    pub(in crate::shell) fn optimise_button(
        tab: &QueryTab,
        disabled: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let compares = tab.from.as_ref().is_some_and(|f| f.compares());
        let (label, which) = if compares {
            ("Compare", Icon::Scales)
        } else {
            ("Optimise", Icon::Gauge)
        };
        Button::new("optimise-query", label)
            .kind(Kind::Quiet)
            .icon(which)
            .disabled(disabled)
            .render(palette)
            .debug_selector(|| "optimise-query".to_owned())
            .when(!disabled, |button| {
                button.on_click(cx.listener(|shell, _, window, cx| {
                    shell.optimise_query(window, cx);
                }))
            })
            .into_any_element()
    }

    fn optimise_query(&mut self, window: &Window, cx: &mut Context<Self>) {
        let reader = self.questions.reader();
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let editor = tab.editor.read(cx);
        let Some(range) = editor.statement() else {
            return;
        };
        // Copied: the editor's text is borrowed from `cx`.
        let sql = editor.slice(range).to_owned();
        tab.panel = Panel::Check;
        if let Some(key) = tab.from.as_ref().and_then(|from| from.rewrites.as_ref()) {
            let sql = sql.trim().trim_end_matches(';');
            self.optimise
                .view
                .update(cx, |view, cx| view.compare_with(key, sql, false, cx));
            cx.notify();
            return;
        }
        let (check, _) = tab.check.get_or_insert_with(|| {
            let check = cx.new(|cx| CheckView::new(reader, false, cx));
            let events = cx.subscribe_in(&check, window, |shell, _, event, window, cx| {
                let CheckEvent::Look(found) = event;
                let found = found.as_ref().clone(); // the section's own copy
                shell.open_optimise(window, cx);
                shell
                    .optimise
                    .view
                    .update(cx, |view, cx| view.show_checked(found, cx));
            });
            (check, events)
        });
        check.update(cx, |check, cx| check.ask(&sql, None, cx));
        cx.notify();
    }
}

/// A change was made here: what happens now, and the way to see it.
fn made_here(took: Duration, palette: &Palette, cx: &Context<Shell>) -> AnyElement {
    let took = time_said(took.as_secs_f64() * 1_000.);
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(S2))
        .bg(rgb(palette.work))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .title()
                .child(icon(Icon::Check, S4, palette.ok))
                .child(format!("Done in {took}")),
        )
        .child(
            div()
                .text_color(rgb(palette.muted))
                .child("Optimise follows what it changed, and tells you if it helped."),
        )
        .child(
            div().pt(px(S3)).child(
                Button::new("see-in-optimise", "See it in Optimise")
                    .icon(Icon::Gauge)
                    .render(palette)
                    .debug_selector(|| "see-in-optimise".to_owned())
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.back_to_optimise(window, cx);
                    })),
            ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(title: &str, sql: &str) -> FromOptimise {
        FromOptimise::new(ForQuery {
            sql: sql.to_owned(),
            title: title.to_owned().into(),
            note: "".into(),
            table: None,
            makes: Some(Made {
                title: title.into(),
                ..Made::default()
            }),
            rewrites: None,
        })
    }

    #[test]
    fn a_change_is_made_once_every_statement_of_it_ran() {
        let sql = "-- Not read once.\nDROP INDEX CONCURRENTLY a;\nDROP INDEX CONCURRENTLY b;\n\n\
                   -- CREATE INDEX a ON t (x);";
        let mut two = from("Drop 2 indexes orders never uses", sql);
        assert_eq!(two.left, 2);
        assert!(!two.ran("SELECT 1"));
        assert!(!two.ran("-- Not read once.\nDROP INDEX CONCURRENTLY a"));
        assert!(two.ran("drop index concurrently b"));

        let mut index = from(
            "Index orders by customer",
            "-- why\nCREATE INDEX i\nON t (x);",
        );
        assert!(
            index.ran("CREATE INDEX another\nON t (x)"),
            "renamed is as good"
        );
    }
}
