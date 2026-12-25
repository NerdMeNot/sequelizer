//! Every change made to a lake, or to one of its tables, by day. One
//! pressed opens where it is: what it changed, the table as it was then,
//! and putting it back, each SQL for Query.

use gpui::{
    AnyElement, Context, Div, EventEmitter, IntoElement, ParentElement, Render, SharedString,
    Styled, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_lake::history::{as_of_sql, changes_sql, restore_sql, undrop_sql};

use super::LakeEvent;
use crate::assets::Icon;
use crate::db::{Change, Connection, Did, Snapshot};
use crate::local::Local;
use crate::motion::{Refresh, soon};
use crate::shell::flat::nothing;
use crate::shell::optimise::page::page;
use crate::theme::size::{ICON_SMALL, PAGE, RADIUS, S1, S2, S3, S6, TIGHT};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, icon};
use crate::units::{clock, day_heading};

/// How many are read at once.
const PAGE_OF: u32 = 100;
/// The seconds in a day.
const DAY: i64 = 86_400;
/// A row's height, and the column its time is in.
const ROW: f32 = 36.;
const TIME: f32 = 52.;

pub(in crate::shell) struct Changes {
    /// Only this table's: its schema and name.
    table: Option<(Box<str>, Box<str>)>,
    connection: Option<Connection>,
    /// This Mac's offset from UTC, in seconds.
    offset: i64,
    /// The newest first; `None` until read.
    listed: Option<Vec<Snapshot>>,
    /// There are older ones than those listed.
    more: bool,
    failed: Option<SharedString>,
    open: Option<u64>,
    reading: Option<Task<()>>,
}

impl EventEmitter<LakeEvent> for Changes {}

impl Changes {
    pub(in crate::shell) const fn new(table: Option<(Box<str>, Box<str>)>) -> Self {
        Self {
            table,
            connection: None,
            offset: 0,
            listed: None,
            more: false,
            failed: None,
            open: None,
            reading: None,
        }
    }

    /// Reads through `connection` from here on; nothing is asked yet.
    pub(in crate::shell) fn set(&mut self, connection: &Connection) {
        self.connection = Some(connection.clone()); // a handle on its queue
        self.listed = None;
        self.open = None;
        self.failed = None;
        self.reading = None;
    }

    /// The same table on a connection opened again: what is listed stays.
    pub(in crate::shell) fn follow(&mut self, connection: &Connection) {
        self.connection = Some(connection.clone()); // a handle on its queue
    }

    pub(super) const fn is_read(&self) -> bool {
        self.listed.is_some() || self.failed.is_some()
    }

    /// Reads the newest again; what is listed stays until they come.
    pub(in crate::shell) fn read_again(&mut self, cx: &mut Context<Self>) {
        self.read(None, cx);
    }

    /// Reads those before `before`, or the newest.
    fn read(&mut self, before: Option<u64>, cx: &mut Context<Self>) {
        let Some(connection) = &self.connection else {
            return;
        };
        // The request's own copy of the name.
        let asking = connection.snapshots(self.table.clone(), before, PAGE_OF);
        let offset = cx
            .global::<Local>()
            .ask(|store| store.local_offset().unwrap_or(0));
        self.reading = Some(cx.spawn(async move |view, cx| {
            let (read, offset) = (asking.await, offset.await.unwrap_or(0));
            view.update(cx, |view, cx| {
                view.reading = None;
                view.offset = offset;
                view.take(before.is_some(), read, cx);
            })
            // The window closed meanwhile.
            .ok();
        }));
        cx.notify();
    }

    fn take(
        &mut self,
        older: bool,
        read: Result<Vec<Snapshot>, crate::db::Error>,
        cx: &mut Context<Self>,
    ) {
        match read {
            Ok(read) => {
                self.failed = None;
                self.more = u32::try_from(read.len()).is_ok_and(|len| len >= PAGE_OF);
                if older {
                    self.listed.get_or_insert_default().extend(read);
                } else {
                    self.listed = Some(read);
                }
            }
            Err(error) => self.failed = Some(error.to_string().into()),
        }
        cx.notify();
    }

    fn press(&mut self, id: u64, cx: &mut Context<Self>) {
        self.open = (self.open != Some(id)).then_some(id);
        cx.notify();
    }

    /// For screenshots.
    pub(super) fn open_nth(&mut self, nth: usize, cx: &mut Context<Self>) {
        let listed = self.listed.as_deref().unwrap_or_default();
        self.open = listed.get(nth).map(|snapshot| snapshot.id);
        cx.notify();
    }

    /// The changes, a heading over each day's.
    fn days(&self, palette: &Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let listed = self.listed.as_deref().unwrap_or_default();
        let now = crate::shell::optimise::now() + self.offset;
        let day_of =
            |snapshot: &Snapshot| (snapshot.at_ms.div_euclid(1000) + self.offset).div_euclid(DAY);
        let mut rows = Vec::with_capacity(listed.len() + 8);
        for (at, snapshot) in listed.iter().enumerate() {
            let day = day_of(snapshot);
            let before = at.checked_sub(1).and_then(|at| listed.get(at));
            if before.map(day_of) != Some(day) {
                rows.push(
                    div()
                        .pt(px(if at == 0 { 0. } else { S3 }))
                        .pb(px(S1))
                        .small()
                        .text_color(rgb(palette.muted))
                        .child(day_heading(day, now.div_euclid(DAY)))
                        .into_any_element(),
                );
            }
            rows.push(self.row(snapshot, palette, cx));
        }
        if self.more {
            let last = listed.last().map(|snapshot| snapshot.id);
            rows.push(
                div()
                    .pt(px(S3))
                    .flex()
                    .child(
                        Button::new("older-changes", "Older changes")
                            .disabled(self.reading.is_some())
                            .render(palette)
                            .on_click(cx.listener(move |view, _, _, cx| view.read(last, cx))),
                    )
                    .into_any_element(),
            );
        }
        rows
    }

    fn row(&self, snapshot: &Snapshot, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let id = snapshot.id;
        let open = self.open == Some(id);
        let said = said(&snapshot.changes, self.table.is_some());
        let by = [&snapshot.message, &snapshot.author]
            .into_iter()
            .flatten()
            .map(|text| &**text)
            .collect::<Vec<_>>()
            .join(" · ");
        let head = div()
            .id(("change", id))
            .debug_selector(move || format!("change-{id}"))
            .h(px(ROW))
            .px(px(S2))
            .flex()
            .items_center()
            .gap(px(S3))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette.hover)))
            .on_click(cx.listener(move |view, _, _, cx| view.press(id, cx)))
            .child(
                div()
                    .w(px(TIME))
                    .flex_none()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(clock(snapshot.at_ms.div_euclid(1000) + self.offset)),
            )
            .child(div().flex_1().min_w_0().truncate().child(said))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(by),
            )
            .child(
                div()
                    .flex_none()
                    .small()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(format!("#{id}")),
            )
            .child(icon(
                if open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                ICON_SMALL,
                palette.muted,
            ));
        div()
            .border_b_1()
            .border_color(rgb(palette.line))
            .child(head)
            .when(open, |d| d.child(self.opened(snapshot, palette, cx)))
            .into_any_element()
    }

    /// Each thing it changed, and what can be done about it.
    fn opened(&self, snapshot: &Snapshot, palette: &Palette, cx: &Context<Self>) -> Div {
        let id = snapshot.id;
        let of_table = self.table.as_ref();
        // One change is said by the row itself.
        let several = snapshot.changes.len() > 1;
        let lines = snapshot
            .changes
            .iter()
            .filter(|change| of_table.is_none_or(|own| change.table.as_ref() == Some(own)))
            .enumerate()
            .map(|(at, change)| {
                let ways = self.ways(id, change, &snapshot.changes);
                div()
                    .flex()
                    .items_center()
                    .gap(px(TIGHT))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(palette.muted))
                            .when(several, |d| {
                                d.child(format!("{} {}", change.did.word(), change.what))
                            }),
                    )
                    .children(ways.into_iter().map(|(label, event)| {
                        let id = SharedString::from(format!("{label}-{id}-{at}"));
                        Button::new(id, label)
                            .kind(Kind::Quiet)
                            .small()
                            .render(palette)
                            // May be pressed again.
                            .on_click(cx.listener(move |_, _, _, cx| cx.emit(event.clone())))
                    }))
            });
        div()
            .pl(px(TIME + S2 + S3))
            .pr(px(S2))
            .pb(px(S3))
            .flex()
            .flex_col()
            .gap(px(S1))
            .children(lines)
    }

    /// What can be done about one change of snapshot `id`.
    fn ways(&self, id: u64, change: &Change, all: &[Change]) -> Vec<(&'static str, LakeEvent)> {
        let (Some((schema, name)), Some(before)) = (&change.table, id.checked_sub(1)) else {
            return Vec::new();
        };
        let lake = self.connection.as_ref().and_then(Connection::lake);
        ways(
            lake.unwrap_or_default(),
            (schema, name),
            (before, id),
            change,
            all,
        )
    }
}

/// The ways on from `change`, made by snapshot `id`, `before` the one
/// before it; `all` is what that snapshot did.
fn ways(
    lake: &str,
    (schema, name): (&str, &str),
    (before, id): (u64, u64),
    change: &Change,
    all: &[Change],
) -> Vec<(&'static str, LakeEvent)> {
    if change.did == Did::Dropped {
        // Another of its name may be there by now.
        return if change.there {
            Vec::new()
        } else {
            vec![(
                "Bring it back",
                LakeEvent::Sql(undrop_sql(schema, name, before)),
            )]
        };
    }
    if !change.there {
        return Vec::new();
    }
    let made = all
        .iter()
        .any(|other| other.did == Did::Created && other.table == change.table);
    let rows = matches!(change.did, Did::Inserted | Did::Deleted);
    [
        rows.then(|| {
            (
                "See the rows",
                LakeEvent::Sql(changes_sql(lake, schema, name, before, id)),
            )
        }),
        Some((
            "As it was then",
            LakeEvent::Sql(as_of_sql(schema, name, id)),
        )),
        // Before it was made there is nothing to put back.
        (rows && !made).then(|| {
            (
                "Undo\u{2026}",
                LakeEvent::Sql(restore_sql(schema, name, before)),
            )
        }),
        Some((
            "Open table",
            LakeEvent::Open {
                schema: schema.into(),
                name: name.into(),
            },
        )),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// What a snapshot did, in a line: "Added rows to sales.orders, and 2
/// more". On a table's own page (`own`) its name goes without saying.
fn said(changes: &[Change], own: bool) -> String {
    let Some(first) = changes.first() else {
        return "Nothing it says".to_owned();
    };
    if own {
        let mut words: Vec<&str> = changes.iter().map(|change| of_own(change.did)).collect();
        words.dedup();
        let (first, rest) = words.split_first().unwrap_or((&"Changed", &[]));
        return std::iter::once((*first).to_owned())
            .chain(rest.iter().map(|word| word.to_lowercase()))
            .collect::<Vec<_>>()
            .join(", ");
    }
    let rest = changes.len() - 1;
    match rest {
        0 => format!("{} {}", first.did.word(), first.what),
        n => format!("{} {}, and {n} more", first.did.word(), first.what),
    }
}

/// What was done to the table whose page it is.
const fn of_own(did: Did) -> &'static str {
    match did {
        Did::Created => "Created",
        Did::Dropped => "Dropped",
        Did::Altered => "Altered",
        Did::Inserted => "Rows added",
        Did::Deleted => "Rows deleted",
        Did::Tidied => "Files tidied",
        Did::Other => "Changed",
    }
}

impl Render for Changes {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let empty = self.listed.as_ref().is_some_and(Vec::is_empty);
        let body = match (&self.failed, self.listed.is_some()) {
            // A cheap reference to the text.
            (Some(why), false) => vec![
                div()
                    .text_color(rgb(palette.danger))
                    .child(why.clone())
                    .into_any_element(),
            ],
            (None, false) => vec![
                soon(
                    "reading-changes",
                    div().text_color(rgb(palette.muted)).child("Reading…"),
                )
                .into_any_element(),
            ],
            _ if empty => vec![nothing(
                "Nothing has changed yet".to_owned(),
                "Each change to the lake is kept here, with who made it where they said so.",
                palette,
            )],
            _ => vec![
                div()
                    .flex()
                    .flex_col()
                    .children(self.days(palette, cx))
                    .into_any_element(),
            ],
        };
        if self.table.is_some() {
            // Under a table's tabs, which have its name and its Refresh.
            return div()
                .id("table-changes")
                .size_full()
                .overflow_y_scroll()
                .px(px(PAGE))
                .py(px(S3))
                .pb(px(S6))
                .rounded(px(RADIUS))
                .children(body)
                .into_any_element();
        }
        let refresh = Refresh::new("refresh-changes", "Read the changes again")
            .busy(self.reading.is_some())
            .on_click(cx.listener(|view, _, _, cx| view.read_again(cx)))
            .into_any_element();
        page(
            "lake-changes-page",
            "Changes",
            "Every change is kept: see what it did, read a table as it was, or put it back.",
            vec![refresh],
            body,
            palette,
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(did: Did, there: bool) -> Change {
        Change {
            did,
            what: "sales.orders".into(),
            table: Some(("sales".into(), "orders".into())),
            there,
        }
    }

    fn labels(change: &Change, all: &[Change]) -> Vec<&'static str> {
        ways("shop", ("sales", "orders"), (6, 7), change, all)
            .into_iter()
            .map(|(label, _)| label)
            .collect()
    }

    #[test]
    fn each_change_offers_what_makes_sense_of_it() {
        let added = change(Did::Inserted, true);
        assert_eq!(
            labels(&added, std::slice::from_ref(&added)),
            [
                "See the rows",
                "As it was then",
                "Undo\u{2026}",
                "Open table"
            ]
        );
        // Nothing was there before the change that made it.
        let made = [change(Did::Created, true), change(Did::Inserted, true)];
        assert!(!labels(&made[1], &made).contains(&"Undo\u{2026}"));
        assert_eq!(labels(&change(Did::Dropped, false), &[]), ["Bring it back"]);
        assert_eq!(labels(&change(Did::Dropped, true), &[]), [] as [&str; 0]);
        assert_eq!(labels(&change(Did::Inserted, false), &[]), [] as [&str; 0]);
    }

    #[test]
    fn a_change_is_said_in_a_line() {
        let all = [change(Did::Created, true), change(Did::Inserted, true)];
        assert_eq!(said(&all, false), "Created sales.orders, and 1 more");
        assert_eq!(said(&all, true), "Created, rows added");
        assert_eq!(said(&[], false), "Nothing it says");
    }
}
