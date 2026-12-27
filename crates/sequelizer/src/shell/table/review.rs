//! Reviewing a table's pending edits before they are committed: the exact
//! statements, the rows they touch, the triggers they set off, and on
//! production the connection's name typed to confirm. A commit the server
//! refuses is rolled back whole, and the dialog says why in the person's
//! terms: a privilege, a row policy, a row someone else changed, their
//! own open transaction, or the server's own words.

use gpui::{
    AnyElement, Context, Entity, FocusHandle, Focusable as _, IntoElement, KeyDownEvent,
    ParentElement, Pixels, Point, SharedString, Styled, Subscription, Task, Window, div,
    prelude::*, px, rgb, rgba,
};
use sequelizer_engine::edit::{Counts, Edits, Pending, Refusal};
use sequelizer_engine::{ColumnDefault, TableDetails};

use super::{Sub, TableEvent, TableView};
use crate::db::{Applied, Connection, Statement, script};
use crate::field::{FieldEvent, TextField};
use crate::grid::{Editable, ResultGrid, Unchangeable};
use crate::theme::Palette;
use crate::theme::size::{RADIUS, RADIUS_LARGE, S1, S2, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, popover_shadow};
use crate::units;

/// The dialog's state.
pub(in crate::shell) struct Review {
    statements: Vec<Statement>,
    script: SharedString,
    counts: Counts,
    /// Triggers the statements set off, by name.
    fires: Vec<Box<str>>,
    /// On production: where the connection's name is typed.
    confirm: Option<Entity<TextField>>,
    focus: FocusHandle,
    state: Committing,
    _typed: Option<Subscription>,
}

impl Review {
    pub(super) const fn is_running(&self) -> bool {
        matches!(self.state, Committing::Running { .. })
    }
}

enum Committing {
    Ready,
    Running {
        _task: Task<()>,
    },
    Refused(Refusal),
    /// The connection failed, or the edits couldn't be written.
    Failed(Box<str>),
    /// The connection was lost before the server said how it ended.
    Unknown,
}

/// Triggers that run for the edits, by name, each once.
fn fired(details: &TableDetails, edits: &Edits) -> Vec<Box<str>> {
    details
        .triggers
        .iter()
        .filter(|trigger| {
            edits.iter().any(|pending| match pending {
                Pending::Update { changes, .. } => {
                    let columns: Vec<&str> = changes.iter().map(|c| &*c.column).collect();
                    trigger.fires_on_update(&columns)
                }
                Pending::Delete { .. } => trigger.fires_on_delete(),
                Pending::Insert { .. } => trigger.fires_on_insert(),
            })
        })
        .map(|trigger| trigger.name.clone())
        .collect()
}

/// What the person may change in `details`, read by key.
pub(super) fn editable(details: &TableDetails) -> Editable {
    let columns = details
        .columns
        .iter()
        .filter(|c| c.readable && c.editable());
    Editable {
        columns: columns.clone().map(|c| c.name.clone()).collect(),
        nullable: columns
            .filter(|c| c.nullable)
            .map(|c| c.name.clone())
            .collect(),
        delete: details.writes.delete,
    }
}

/// "1 change", "3 changes".
fn changes(n: usize) -> String {
    units::count(u64::try_from(n).unwrap_or(u64::MAX), "change", "changes")
}

impl TableView {
    /// ⌘S, or the status bar's button: shows the statements the pending
    /// edits make, to commit or go back.
    pub(in crate::shell) fn open_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(table) = self.table() else {
            return;
        };
        let grid = self.grid.read(cx);
        let edits = grid.edits();
        if edits.is_empty() {
            return;
        }
        let counts = edits.counts();
        let fires = fired(table.details(), edits);
        let (statements, state) = match table.statements(edits) {
            Some(Ok(statements)) => (statements, Committing::Ready),
            Some(Err(error)) => (Vec::new(), Committing::Failed(error.to_string().into())),
            None => (
                Vec::new(),
                Committing::Failed("the table has no key to find its rows by".into()),
            ),
        };
        let focus = cx.focus_handle();
        let confirm = self
            .confirm
            .as_ref()
            .map(|name| cx.new(|cx| TextField::new("", cx).mono().with_placeholder(name.clone())));
        let typed = confirm.as_ref().map(|field| {
            cx.subscribe_in(field, window, |view, _, event, _, cx| match event {
                FieldEvent::Submit => view.press_commit(cx),
                FieldEvent::Changed => cx.notify(),
            })
        });
        match &confirm {
            Some(field) => field.read(cx).focus_handle(cx).focus(window, cx),
            None => focus.focus(window, cx),
        }
        self.review = Some(Review {
            script: script(&statements).into(),
            statements,
            counts,
            fires,
            confirm,
            focus,
            state,
            _typed: typed,
        });
        cx.notify();
    }

    /// Back to the grid, the edits still pending.
    fn close_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // How it ends has to be seen: closed now, it would be missed.
        if self.is_committing() {
            return;
        }
        self.review = None;
        self.grid.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Whether its changes are on their way to the server.
    pub(in crate::shell) const fn is_committing(&self) -> bool {
        match &self.review {
            Some(review) => review.is_running(),
            None => false,
        }
    }

    /// Whether Commit may be pressed: nothing running, and on production
    /// the connection's name typed exactly.
    fn may_commit(&self, review: &Review, cx: &gpui::App) -> bool {
        let typed = match (&review.confirm, &self.confirm) {
            (Some(field), Some(name)) => field.read(cx).text() == name.as_ref(),
            _ => true,
        };
        typed
            && !review.statements.is_empty()
            && !matches!(
                review.state,
                Committing::Running { .. } | Committing::Unknown
            )
    }

    /// Commit: the shell, which holds the connection, runs them.
    fn press_commit(&self, cx: &mut Context<Self>) {
        if self
            .review
            .as_ref()
            .is_some_and(|review| self.may_commit(review, cx))
        {
            cx.emit(TableEvent::Commit);
        }
    }

    /// Runs the reviewed statements on `connection`.
    pub(in crate::shell) fn commit(
        &mut self,
        connection: &Connection,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(review) = self.review.as_mut() else {
            return;
        };
        // The request's own copy: it travels to the connection's task,
        // and the dialog keeps showing them meanwhile.
        let applying = connection.apply_edits(review.statements.clone());
        let task = cx.spawn_in(window, async move |view, cx| {
            let applied = applying.await;
            view.update_in(cx, |view, window, cx| {
                view.committed(applied, window, cx);
            })
            .ok();
        });
        review.state = Committing::Running { _task: task };
        cx.notify();
    }

    fn committed(
        &mut self,
        applied: Result<Applied, crate::db::Error>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(review) = self.review.as_mut() else {
            return;
        };
        match applied {
            Ok(Applied::Done { .. }) => {
                review.state = Committing::Ready;
                self.grid.update(cx, ResultGrid::discard_edits);
                self.close_review(window, cx);
                // The rows as they are now, triggers' work included.
                cx.emit(TableEvent::Filtered);
            }
            Ok(Applied::Refused(refusal)) => review.state = Committing::Refused(refusal),
            Err(error) if error.lost() => review.state = Committing::Unknown,
            Err(error) => review.state = Committing::Failed(error.to_string().into()),
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(in crate::shell) fn answer_commit(
        &mut self,
        applied: Result<Applied, crate::db::Error>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.committed(applied, window, cx);
    }

    /// A refused change explained under the cell: why this column, row
    /// or table can't take it.
    pub(super) fn explain_refusal(
        &self,
        column: usize,
        why: Unchangeable,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let grid = self.grid.read(cx);
        let name: Box<str> = grid
            .columns()
            .and_then(|columns| columns.get(column))
            .map_or_else(|| "this column".into(), |c| c.name.clone());
        let detail = self
            .table()
            .and_then(|t| t.details().columns.iter().find(|c| c.name == name));
        let login = &self.login;
        let table = &self.name;
        let words = match why {
            Unchangeable::Column if self.keyless || self.table().is_none() => format!(
                "{table} has no primary key or unique key that tells its rows apart, so none can be \
                 changed here."
            ),
            Unchangeable::Column => match detail {
                Some(c) if matches!(c.default, Some(ColumnDefault::Generated { .. })) => {
                    format!("{name} is generated: the server computes it from other columns.")
                }
                Some(c) if matches!(c.default, Some(ColumnDefault::Identity { always: true })) => {
                    format!("{name} is an identity column: the server numbers it.")
                }
                _ => format!("{login} may read {name} but not change it. Grants shows who may."),
            },
            Unchangeable::NotNull => format!("{name} may not be NULL."),
            Unchangeable::Cut => {
                "This value is too long to change here. Space shows it whole.".to_owned()
            }
            Unchangeable::Deleted => "This row is to be deleted. ⌘⌫ keeps it.".to_owned(),
            Unchangeable::Delete => format!("{login} may not delete rows from {table}."),
        };
        let words = SharedString::from(words);
        self.grid
            .update(cx, |grid, cx| grid.explain(anchor, words, cx));
    }

    /// The dialog over the table, while reviewing.
    pub(super) fn review_view(
        &self,
        review: &Review,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let production = self.confirm.is_some();
        let title = format!(
            "Commit {}{}?",
            changes(review.counts.edits()),
            if production { " to production" } else { "" }
        );
        let rows = review.counts.rows();
        let affects = {
            let rows = units::count(u64::try_from(rows).unwrap_or(u64::MAX), "row", "rows");
            match review.fires.len() {
                0 => format!("Affects {rows}."),
                n => format!(
                    "Affects {rows}. Fires {} ({}).",
                    units::count(u64::try_from(n).unwrap_or(u64::MAX), "trigger", "triggers"),
                    review.fires.join(", ")
                ),
            }
        };
        let may = self.may_commit(review, cx);
        let refused = self.refused_view(review, palette, cx);
        let card = div()
            .id("review")
            .track_focus(&review.focus)
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => view.close_review(window, cx),
                    "enter" if event.keystroke.modifiers.platform => {
                        view.press_commit(cx);
                    }
                    _ => {}
                }
            }))
            .w(px(640.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(S3))
            .p(px(S6))
            .rounded(px(RADIUS_LARGE))
            .bg(rgb(palette.work))
            .border_1()
            .border_color(rgb(palette.border))
            .when(production, |d| {
                d.border_t_4().border_color(rgb(palette.red))
            })
            .shadow(popover_shadow(palette))
            .child(div().title().semibold().child(title))
            .child(script_view(&review.script, palette))
            .child(div().body().child(affects))
            .children(refused)
            .children(review.confirm.as_ref().map(|field| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(
                        div()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child("Type the connection name to confirm"),
                    )
                    .child(
                        div()
                            .debug_selector(|| "review-confirm".to_owned())
                            // Entity handles are cheap references.
                            .child(field.clone()),
                    )
            }))
            .child(Self::review_buttons(review, may, palette, cx));
        div()
            .id("review-scrim")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(S6))
            .bg(rgba(palette.shadow))
            .occlude()
            .child(card)
            .into_any_element()
    }

    /// Back, and Commit (while it may be pressed).
    fn review_buttons(
        review: &Review,
        may: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let running = matches!(review.state, Committing::Running { .. });
        div()
            .flex()
            .justify_end()
            .gap(px(S2))
            .child(
                Button::new("review-back", "Back")
                    .kind(Kind::Secondary)
                    .keys("esc")
                    .render(palette)
                    .debug_selector(|| "review-back".to_owned())
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.close_review(window, cx);
                    })),
            )
            .child(
                Button::new(
                    "review-commit",
                    if running {
                        "Committing…".to_owned()
                    } else {
                        format!("Commit {}", changes(review.counts.edits()))
                    },
                )
                .kind(Kind::Primary)
                .keys("⌘↩")
                .disabled(!may)
                .render(palette)
                .debug_selector(|| "review-commit".to_owned())
                .on_click(cx.listener(|view, _, _, cx| {
                    view.press_commit(cx);
                })),
            )
    }

    /// Why the last commit was refused, and where to go about it.
    fn refused_view(
        &self,
        review: &Review,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let (title, words, next): (String, String, Option<(&'static str, Next)>) = match &review
            .state
        {
            Committing::Ready | Committing::Running { .. } => return None,
            Committing::Failed(message) => (
                "Nothing was committed".to_owned(),
                message.to_string(),
                None,
            ),
            Committing::Unknown => (
                "This may have been committed, or not".to_owned(),
                "The connection was lost before the server answered. Look at the rows as they are now before you commit again; your changes are kept until you discard them.".to_owned(),
                Some(("Read the rows again", Next::Look)),
            ),
            Committing::Refused(refusal) => self.refusal_words(refusal, review.statements.len()),
        };
        let action = next.map(|(label, next)| {
            Button::new("review-next", label)
                .kind(Kind::Secondary)
                .small()
                .render(palette)
                .debug_selector(|| "review-next".to_owned())
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.close_review(window, cx);
                    match next {
                        Next::Show(sub) => view.show(sub, cx),
                        Next::Look => cx.emit(TableEvent::Filtered),
                        Next::ReadAgain => {
                            view.grid.update(cx, ResultGrid::discard_edits);
                            cx.emit(TableEvent::Filtered);
                        }
                    }
                }))
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(S1))
                .p(px(S3))
                .rounded(px(RADIUS))
                .border_1()
                .border_color(rgb(palette.danger))
                .child(
                    div()
                        .semibold()
                        .text_color(rgb(palette.danger))
                        .child(title),
                )
                .child(div().body().child(words))
                .children(action.map(|a| div().pt(px(S1)).child(a)))
                .into_any_element(),
        )
    }

    /// A refusal in the person's terms: what happened, what it means, and
    /// where to look.
    fn refusal_words(
        &self,
        refusal: &Refusal,
        statements: usize,
    ) -> (String, String, Option<(&'static str, Next)>) {
        let login = &self.login;
        let table = &self.name;
        let which = |at: usize| {
            if statements > 1 {
                format!("Statement {} of {statements}", at + 1)
            } else {
                "The statement".to_owned()
            }
        };
        let nothing = "Nothing was committed.";
        match refusal {
            Refusal::InTransaction => (
                "A transaction is open on this connection".to_owned(),
                format!(
                    "A query tab began a transaction that hasn't ended. Commit or roll it back there first: committing here would commit it too. {nothing}"
                ),
                None,
            ),
            Refusal::Privilege { statement, message } => (
                format!("{login} may not make this change"),
                format!("{} was refused: {message}. {nothing}", which(*statement)),
                Some(("Who may? Grants", Next::Show(Sub::Grants))),
            ),
            Refusal::RowPolicy { statement, message } => (
                "A row-level security policy refused it".to_owned(),
                format!(
                    "{} was refused on {table}: {message}. {nothing}",
                    which(*statement)
                ),
                Some(("See the policies", Next::Show(Sub::Policies))),
            ),
            Refusal::Stale { statement } => (
                "A row changed since you read it".to_owned(),
                format!(
                    "{} found no row as you saw it: someone else changed or deleted it. {nothing}",
                    which(*statement)
                ),
                Some(("Discard edits and read again", Next::ReadAgain)),
            ),
            Refusal::Server {
                statement,
                message,
                detail,
            } => (
                format!("{} was refused", which(*statement)),
                match detail {
                    Some(detail) => format!("{message}. {detail} {nothing}"),
                    None => format!("{message}. {nothing}"),
                },
                None,
            ),
        }
    }
}

/// Where a refusal's button goes.
#[derive(Debug, Clone, Copy)]
enum Next {
    Show(Sub),
    ReadAgain,
    /// The rows as they are now, the edits still pending over them.
    Look,
}

/// The statements, one line each, their notes muted.
fn script_view(script: &str, palette: &Palette) -> impl IntoElement {
    let lines: Vec<AnyElement> = script
        .lines()
        .map(|line| {
            let (code, note) = line
                .split_once(" -- ")
                .map_or((line, None), |(code, note)| (code, Some(note)));
            div()
                .flex()
                .gap(px(S2))
                .child(div().whitespace_nowrap().child(code.to_owned()))
                .children(note.map(|note| {
                    div()
                        .text_color(rgb(palette.muted))
                        .child(format!("-- {note}"))
                }))
                .into_any_element()
        })
        .collect();
    div()
        .id("review-script")
        .max_h(px(280.))
        .overflow_y_scroll()
        .p(px(S4))
        .rounded(px(RADIUS))
        .bg(rgb(palette.stripe))
        .mono()
        .children(lines)
}
