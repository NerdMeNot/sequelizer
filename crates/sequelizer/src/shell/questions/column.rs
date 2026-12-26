//! Finding a column and saying what to do with it: hold the rows to its
//! values, sum it up, gather by it. One flat list, as the filters over a
//! table's Data have: the query's own tables, then those one step away
//! through a reference, what each column means beside its name, and under
//! the one picked its test and commonest values, its sums, or its spans.

use gpui::{
    AnyElement, App, Context, Entity, Focusable as _, IntoElement, ParentElement, Pixels, Point,
    SharedString, Styled, Subscription, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_context::{Name, Table};
use sequelizer_engine::chart::Held;
use sequelizer_engine::filter::{Family, TestKind, Unit};
use sequelizer_engine::question::{
    Against, Built, Col, Each, Holds, Joined, Measure, Only, Step, Sum,
};

use super::pick::Pop;
use super::sheet::{Extra, join_place};
use super::{Mode, Questions};
use crate::field::{FieldEvent, TextField};
use crate::shell::filters::{LIST, family_icon, first_test, holds, mark, row, test_of, value_row};
use crate::shell::value::{footer, panel, search_row};
use crate::theme::Palette;
use crate::theme::size::{RADIUS, S1, S2};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind};
use crate::units;

/// What the column is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    /// "Only where", on a question being built.
    Only,
    /// "Show".
    Show,
    /// "For each".
    Each,
    /// A filter for now, on a question being asked.
    Extra,
    /// What a figure pressed is told apart by.
    Broken,
}

/// Where a column is reached from.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    /// The table built from (0), or the nth joined.
    Table(usize),
    /// A table the query reads, by the name the query has for it.
    Handle(Box<str>),
    /// One step away, through this reference.
    Through(Box<str>, Joined),
}

struct Choice {
    place: Place,
    schema: Box<str>,
    table: Box<str>,
    name: Box<str>,
    type_name: Box<str>,
    /// What it holds, from Meaning or its comment.
    means: Option<SharedString>,
}

struct Group {
    heading: SharedString,
    choices: Vec<Choice>,
}

/// The column picked, and what is being said of it.
struct Picked {
    group: usize,
    at: usize,
    family: Family,
    kind: TestKind,
    /// The tests are listed, for picking another.
    testing: bool,
    unit: Unit,
    field: Entity<TextField>,
    chosen: Vec<Box<str>>,
    common: Vec<(Box<str>, f32)>,
    _events: Subscription,
    _reading: Option<Task<()>>,
}

pub(super) struct ColumnPick {
    role: Role,
    groups: Vec<Group>,
    find: Entity<TextField>,
    picked: Option<Picked>,
    /// What was pressed on the answer, and where, for [`Role::Broken`].
    within: Option<Within>,
    _events: Subscription,
}

/// The rows a figure pressed was made of: the values they share, what
/// those are called, and where the press was.
#[derive(Clone)]
pub(in crate::shell) struct Within {
    pub held: Held,
    pub said: String,
    pub at: Point<Pixels>,
}

impl ColumnPick {
    /// Where it opens, if not under a button.
    pub(super) fn at(&self) -> Option<Point<Pixels>> {
        self.within.as_ref().map(|within| within.at)
    }

    pub(super) const fn role(&self) -> Role {
        self.role
    }
}

impl Questions {
    /// Opens the picker for `role` on the question open.
    pub(super) fn pick_column(&mut self, role: Role, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_column_within(role, None, window, cx);
    }

    /// The same, for the rows `within` a figure that was pressed.
    pub(super) fn pick_column_within(
        &mut self,
        role: Role,
        within: Option<Within>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let groups = self.groups(role, cx);
        let find = cx.new(|cx| {
            TextField::new("", cx)
                .frameless()
                .with_placeholder("Find a column")
        });
        let events = cx.subscribe_in(&find, window, |view, _, event: &FieldEvent, window, cx| {
            if let FieldEvent::Submit = event {
                view.pick_first(window, cx);
            }
            cx.notify();
        });
        find.read(cx).focus_handle(cx).focus(window, cx);
        if let Some(open) = &mut self.open {
            open.pop = Some(Pop::Column(ColumnPick {
                role,
                groups,
                find,
                within,
                picked: None,
                _events: events,
            }));
        }
        cx.notify();
    }

    /// The columns that can be picked: the question's tables, then what
    /// they refer to.
    fn groups(&self, role: Role, cx: &App) -> Vec<Group> {
        let Some(open) = &self.open else {
            return Vec::new();
        };
        let catalog = &self.source.catalog;
        let built = open.sheet.asks.built.as_ref();
        if let (Some(built), Mode::Building) = (built, &open.mode) {
            let base = catalog.get(&Name::new(&built.schema, &built.table));
            let own = base.map(|table| (table, Place::Table(0)));
            let joined = built.joins.iter().enumerate().filter_map(|(at, join)| {
                let table = catalog.get(&Name::new(&join.schema, &join.table))?;
                Some((table, Place::Table(at + 1)))
            });
            let mut groups: Vec<Group> = own
                .into_iter()
                .chain(joined)
                .map(|(table, place)| self.group(self.called(table), table, &place, cx))
                .collect();
            for (table, join) in base.into_iter().flat_map(|base| self.references(base)) {
                if !built.joins.contains(&join) {
                    let place = Place::Through(built.table.clone(), join);
                    groups.push(self.group(through_said(table), table, &place, cx));
                }
            }
            return groups;
        }
        debug_assert!(
            matches!(role, Role::Extra | Role::Broken),
            "only a filter is added to SQL"
        );
        let path: Vec<&str> = self.source.search_path.iter().map(|s| &**s).collect();
        let reads = sequelizer_sql::blanks::reads(
            self.source.dialect,
            &open.sheet.asks.sql,
            catalog,
            &path,
        );
        let mut groups: Vec<Group> = reads
            .iter()
            .map(|read| {
                // The place's own copy of the query's name for it.
                let place = Place::Handle(read.handle.clone());
                self.group(self.called(read.table), read.table, &place, cx)
            })
            .collect();
        if role == Role::Broken {
            // Names tell rows apart; a number seldom does.
            for group in &mut groups {
                group
                    .choices
                    .sort_by_key(|choice| match Family::of(&choice.type_name) {
                        Family::Text | Family::Boolean | Family::Other => 0,
                        Family::Time => 1,
                        Family::Number | Family::Json => 2,
                    });
            }
        }
        // A figure is told apart by what its own rows have.
        let onwards = reads.iter().filter(|_| role != Role::Broken);
        for read in onwards {
            for (table, join) in self.references(read.table) {
                // Already in the query, it is picked there.
                if reads.iter().any(|other| other.table.name == table.name) {
                    continue;
                }
                let place = Place::Through(read.handle.clone(), join);
                groups.push(self.group(through_said(table), table, &place, cx));
            }
        }
        groups
    }

    fn called(&self, table: &Table) -> String {
        let name = &table.name;
        self.source.dialect.called(&name.schema, &name.table)
    }

    /// The tables `from` refers to, and the step to each.
    pub(super) fn references(&self, from: &Table) -> Vec<(&Table, Joined)> {
        from.references
            .iter()
            .filter(|reference| reference.target != from.name)
            .filter_map(|reference| {
                let table = self.source.catalog.get(&reference.target)?;
                let join = Joined {
                    // A question keeps its own names: the catalog changes.
                    columns: reference.columns.to_vec(),
                    schema: reference.target.schema.clone(),
                    table: reference.target.table.clone(),
                    target_columns: reference.target_columns.to_vec(),
                };
                Some((table, join))
            })
            .collect()
    }

    fn group(&self, heading: String, table: &Table, place: &Place, cx: &App) -> Group {
        let meaning = self.meaning.as_ref().and_then(gpui::WeakEntity::upgrade);
        let facts = meaning
            .as_ref()
            .and_then(|meaning| meaning.read(cx).facts_of(&table.name));
        let choices = table
            .columns
            .iter()
            .map(|column| {
                let known = facts
                    .and_then(|facts| facts.column(&column.name))
                    .and_then(|column| column.means.as_ref())
                    .map(ToString::to_string);
                let said = known.or_else(|| column.comment.as_deref().map(str::to_owned));
                Choice {
                    place: place.clone(),
                    schema: table.name.schema.clone(),
                    table: table.name.table.clone(),
                    name: column.name.clone(),
                    type_name: column.type_name.clone(),
                    means: said.map(SharedString::from),
                }
            })
            .collect();
        Group {
            heading: heading.into(),
            choices,
        }
    }

    /// Return in the box: the first column found.
    fn pick_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pick) = self.column_pick() else {
            return;
        };
        let typed = pick.find.read(cx).text().trim();
        let first = pick.groups.iter().enumerate().find_map(|(group, one)| {
            let at = one.choices.iter().position(|c| holds(&c.name, typed))?;
            Some((group, at))
        });
        if let Some((group, at)) = first {
            self.pick_choice(group, at, window, cx);
        }
    }

    fn column_pick(&self) -> Option<&ColumnPick> {
        match self.open.as_ref()?.pop.as_ref()? {
            Pop::Column(pick) => Some(pick),
            _ => None,
        }
    }

    fn column_pick_mut(&mut self) -> Option<&mut ColumnPick> {
        match self.open.as_mut()?.pop.as_mut()? {
            Pop::Column(pick) => Some(pick),
            _ => None,
        }
    }

    /// A column pressed: gathered by at once where there is nothing more
    /// to say, otherwise what can be said of it opens under it.
    fn pick_choice(
        &mut self,
        group: usize,
        at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pick) = self.column_pick() else {
            return;
        };
        let role = pick.role;
        let Some(choice) = pick.groups.get(group).and_then(|g| g.choices.get(at)) else {
            return;
        };
        if pick
            .picked
            .as_ref()
            .is_some_and(|p| (p.group, p.at) == (group, at))
        {
            if let Some(pick) = self.column_pick_mut() {
                pick.picked = None;
            }
            cx.notify();
            return;
        }
        let family = Family::of(&choice.type_name);
        if family != Family::Time {
            match role {
                Role::Each => return self.gather(group, at, None, cx),
                Role::Broken => return self.break_by(group, at, None, cx),
                Role::Only | Role::Show | Role::Extra => {}
            }
        }
        let kind = first_test(family);
        let start = if kind == TestKind::InLast { "30" } else { "" };
        let field = cx.new(|cx| {
            TextField::new(start, cx)
                .frameless()
                .with_placeholder("Value")
        });
        let events = cx.subscribe(&field, |view, _, event: &FieldEvent, cx| {
            if let FieldEvent::Submit = event {
                view.apply_column(cx);
            }
            cx.notify();
        });
        let filters = matches!(role, Role::Only | Role::Extra);
        if filters {
            field.read(cx).focus_handle(cx).focus(window, cx);
        }
        let reading = (filters && !matches!(family, Family::Json | Family::Time))
            .then(|| self.reader.read(cx).window())
            .flatten()
            .map(|connection| {
                connection.common_values(&choice.schema, &choice.table, &choice.name)
            });
        let reading = reading.map(|reading| {
            cx.spawn(async move |view, cx| {
                // Statistics that can't be read leave the list without them.
                let values = reading.await.unwrap_or_default();
                view.update(cx, |view, cx| {
                    let picked = view.column_pick_mut().and_then(|p| p.picked.as_mut());
                    if let Some(picked) = picked {
                        picked.common = values.into_iter().collect();
                    }
                    cx.notify();
                })
                // The window closed meanwhile.
                .ok();
            })
        });
        if let Some(pick) = self.column_pick_mut() {
            pick.picked = Some(Picked {
                group,
                at,
                family,
                kind,
                testing: false,
                unit: Unit::Day,
                field,
                chosen: Vec::new(),
                common: Vec::new(),
                _events: events,
                _reading: reading,
            });
        }
        cx.notify();
    }

    // ---- What was picked, put to use ----

    fn choice(&self, group: usize, at: usize) -> Option<&Choice> {
        self.column_pick()?.groups.get(group)?.choices.get(at)
    }

    /// Changes what is built with the column at (`group`, `at`), its
    /// table joined first where it isn't yet.
    fn build_with(
        &mut self,
        (group, at): (usize, usize),
        change: impl FnOnce(Built, Col) -> Built,
        cx: &mut Context<Self>,
    ) {
        let Some(choice) = self.choice(group, at) else {
            return;
        };
        let (place, name, type_name) = (
            // The question's own copies: the picker closes.
            choice.place.clone(),
            choice.name.clone(),
            choice.type_name.clone(),
        );
        self.change_built(
            |mut built| {
                let table = match &place {
                    Place::Table(table) => *table,
                    Place::Through(_, join) => join_place(&mut built, join),
                    Place::Handle(_) => 0,
                };
                let col = Col {
                    table,
                    name,
                    type_name,
                };
                change(built, col)
            },
            cx,
        );
    }

    fn gather(&mut self, group: usize, at: usize, by: Option<Step>, cx: &mut Context<Self>) {
        self.build_with(
            (group, at),
            |mut built, col| {
                let each = Each { col, by };
                if !built.each.contains(&each) {
                    built.each.push(each);
                }
                built
            },
            cx,
        );
    }

    fn sum_up(&mut self, place: Option<(usize, usize)>, sum: Sum, cx: &mut Context<Self>) {
        let add = |mut built: Built, col: Option<Col>| {
            let measure = Measure { sum, col };
            // How many rows is only what a question starts with: the first
            // thing summed up takes its place, and is what the chart draws.
            if built.show.iter().all(|m| m.sum == Sum::Rows) && sum != Sum::Rows {
                built.show.clear();
            }
            if !built.show.contains(&measure) {
                built.show.push(measure);
            }
            built
        };
        match place {
            Some(place) => self.build_with(place, |built, col| add(built, Some(col)), cx),
            None => self.change_built(|built| add(built, None), cx),
        }
    }

    /// The condition as it stands in the picker.
    fn drafted(picked: &Picked, cx: &App) -> Option<Holds> {
        test_of(
            picked.kind,
            picked.field.read(cx).text(),
            picked.unit,
            &picked.chosen,
        )
        .map(Holds::Fixed)
    }

    /// Add filter, or Apply.
    fn apply_column(&mut self, cx: &mut Context<Self>) {
        let Some(pick) = self.column_pick() else {
            return;
        };
        let role = pick.role;
        let Some(picked) = &pick.picked else {
            return;
        };
        let place = (picked.group, picked.at);
        let Some(held) = Self::drafted(picked, cx) else {
            return;
        };
        match role {
            Role::Only => self.build_with(
                place,
                |mut built, col| {
                    built.only.push(Only { col, holds: held });
                    built
                },
                cx,
            ),
            Role::Extra => self.add_extra(place, held, cx),
            Role::Show | Role::Each | Role::Broken => {}
        }
    }

    /// The figure pressed, told apart by the column picked.
    fn break_by(&mut self, group: usize, at: usize, step: Option<Step>, cx: &mut Context<Self>) {
        let Some(choice) = self.choice(group, at) else {
            return;
        };
        let Place::Handle(handle) = &choice.place else {
            return;
        };
        // The picker closes: its own copies.
        let column = (handle.clone(), choice.name.clone());
        let taken = self.open.as_mut().and_then(|open| open.pop.take());
        if let Some(Pop::Column(pick)) = taken
            && let Some(within) = pick.within
        {
            self.broken_by((&column.0, &column.1), step, &within, cx);
        }
        cx.notify();
    }

    fn add_extra(&mut self, (group, at): (usize, usize), held: Holds, cx: &mut Context<Self>) {
        let Some(choice) = self.choice(group, at) else {
            return;
        };
        let (handle, through) = match &choice.place {
            // The filter's own copies: the picker closes.
            Place::Handle(handle) => (handle.clone(), None),
            Place::Through(handle, join) => (handle.clone(), Some(join.clone())),
            Place::Table(_) => return,
        };
        let extra = Extra {
            handle,
            through,
            only: Only {
                col: Col {
                    table: 0,
                    name: choice.name.clone(),
                    type_name: choice.type_name.clone(),
                },
                holds: held,
            },
        };
        if let Some(open) = &mut self.open {
            open.sheet.extras.push(extra);
            open.pop = None;
        }
        self.run(cx);
    }

    /// "Ask each time": the column's value becomes a filter to fill in.
    fn ask_each_time(&mut self, cx: &mut Context<Self>) {
        let Some(picked) = self.column_pick().and_then(|pick| pick.picked.as_ref()) else {
            return;
        };
        let place = (picked.group, picked.at);
        let timely = picked.family == Family::Time;
        let (Some(open), Some(choice)) = (&self.open, self.choice(place.0, place.1)) else {
            return;
        };
        let name = open
            .sheet
            .free_name(if timely { "since" } else { &choice.name });
        let against = if timely { Against::From } else { Against::Is };
        self.build_with(
            place,
            |mut built, col| {
                built.only.push(Only {
                    col,
                    holds: Holds::Asked(against, name.into()),
                });
                built
            },
            cx,
        );
    }

    /// `SEQUELIZER_DEV_QUESTION`'s steps in the picker (see `dev.rs`).
    pub(super) fn dev_column(
        &mut self,
        what: &str,
        of: &str,
        (step, sum): (Option<Step>, Option<Sum>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let place = self
            .column_pick()
            .and_then(|pick| pick.picked.as_ref())
            .map(|picked| (picked.group, picked.at));
        match (what, place) {
            ("pick", _) => {
                let found = self.column_pick().and_then(|pick| {
                    pick.groups.iter().enumerate().find_map(|(group, one)| {
                        let at = one.choices.iter().position(|c| *c.name == *of)?;
                        Some((group, at))
                    })
                });
                if let Some((group, at)) = found {
                    self.pick_choice(group, at, window, cx);
                }
            }
            ("common", Some(_)) => self.take_common(of, cx),
            ("apply", Some(_)) => self.apply_column(cx),
            ("ask", Some(_)) => self.ask_each_time(cx),
            ("step", Some((group, at))) => {
                if self.column_pick().is_some_and(|p| p.role == Role::Broken) {
                    self.break_by(group, at, step, cx);
                } else {
                    self.gather(group, at, step, cx);
                }
            }
            ("sum", place) => {
                if let Some(sum) = sum {
                    self.sum_up(place, sum, cx);
                }
            }
            _ => {}
        }
    }

    // ---- Drawing ----

    pub(super) fn column_panel(
        pick: &ColumnPick,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let typed = pick.find.read(cx).text().trim();
        let mut shown = Vec::new();
        if pick.role == Role::Show && holds(Sum::Rows.name(), typed) {
            shown.push(
                value_row("pick-rows", Sum::Rows.name(), false, palette)
                    .on_click(cx.listener(|view, _, _, cx| view.sum_up(None, Sum::Rows, cx)))
                    .into_any_element(),
            );
        }
        for (group, one) in pick.groups.iter().enumerate() {
            let found: Vec<AnyElement> = one
                .choices
                .iter()
                .enumerate()
                .filter(|(_, choice)| holds(&choice.name, typed) && suits(pick.role, choice))
                .map(|(at, choice)| {
                    let picked = pick
                        .picked
                        .as_ref()
                        .filter(|p| (p.group, p.at) == (group, at));
                    div()
                        .child(Self::choice_row(
                            (group, at),
                            choice,
                            picked.is_some(),
                            palette,
                            cx,
                        ))
                        .children(
                            picked
                                .map(|picked| Self::under(pick.role, picked, choice, palette, cx)),
                        )
                        .into_any_element()
                })
                .collect();
            if !found.is_empty() {
                shown.push(
                    row()
                        .small()
                        .text_color(rgb(palette.muted))
                        // The heading is a cheap shared string.
                        .child(one.heading.clone())
                        .into_any_element(),
                );
                shown.extend(found);
            }
        }
        let none = shown.is_empty();
        let filters = matches!(pick.role, Role::Only | Role::Extra);
        let ready = pick
            .picked
            .as_ref()
            .is_some_and(|picked| Self::drafted(picked, cx).is_some());
        panel("column-pick", window, palette)
            .child(search_row(&pick.find, palette))
            .child(
                div()
                    .id("column-list")
                    .max_h(px(LIST))
                    .overflow_y_scroll()
                    .p(px(S1))
                    .children(shown)
                    .when(none, |d| {
                        d.child(
                            div()
                                .p(px(S2))
                                .small()
                                .text_color(rgb(palette.muted))
                                .child("No column by that name"),
                        )
                    }),
            )
            .when(filters, |d| {
                let only = pick.role == Role::Only;
                d.child(
                    footer(palette)
                        .when(only, |d| {
                            d.child(
                                Button::new("ask-each-time", "Ask each time")
                                    .kind(Kind::Quiet)
                                    .small()
                                    .disabled(pick.picked.is_none())
                                    .render(palette)
                                    .on_click(cx.listener(|view, _, _, cx| view.ask_each_time(cx))),
                            )
                        })
                        .child(
                            Button::new("column-apply", if only { "Add filter" } else { "Apply" })
                                .kind(Kind::Primary)
                                .small()
                                .disabled(!ready)
                                .render(palette)
                                .on_click(cx.listener(|view, _, _, cx| view.apply_column(cx))),
                        ),
                )
            })
            .into_any_element()
    }

    fn choice_row(
        (group, at): (usize, usize),
        choice: &Choice,
        picked: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let family = Family::of(&choice.type_name);
        row()
            .id(SharedString::from(format!("choice-{group}-{at}")))
            .debug_selector(move || format!("choice-{group}-{at}"))
            .rounded(px(RADIUS))
            .cursor_pointer()
            .when(picked, |d| d.bg(rgb(palette.selection)))
            .when(!picked, |d| d.hover(|s| s.bg(rgb(palette.hover))))
            .child(mark(Some(family_icon(family)), palette.muted))
            .child(div().flex_none().mono().child(choice.name.to_string()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .small()
                    .text_color(rgb(palette.muted))
                    // What it means is a cheap shared string.
                    .children(choice.means.clone()),
            )
            .on_click(cx.listener(move |view, _, window, cx| {
                view.pick_choice(group, at, window, cx);
            }))
    }

    /// What can be said of the column picked.
    fn under(
        role: Role,
        picked: &Picked,
        choice: &Choice,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let place = (picked.group, picked.at);
        match role {
            Role::Show => div()
                .children(Sum::of(picked.family).iter().map(|&sum| {
                    value_row(sum.key(), sum.name(), false, palette).on_click(
                        cx.listener(move |view, _, _, cx| view.sum_up(Some(place), sum, cx)),
                    )
                }))
                .into_any_element(),
            Role::Each | Role::Broken => {
                // A date has no hours to gather by.
                let whole_days = choice.type_name.eq_ignore_ascii_case("date");
                div()
                    .children(
                        Step::ALL
                            .into_iter()
                            .filter(|step| !(whole_days && *step == Step::Hour))
                            .map(|step| {
                                let words = format!("By {}", step.word());
                                value_row(step.word(), words, false, palette).on_click(cx.listener(
                                    move |view, _, _, cx| {
                                        if role == Role::Broken {
                                            view.break_by(place.0, place.1, Some(step), cx);
                                        } else {
                                            view.gather(place.0, place.1, Some(step), cx);
                                        }
                                    },
                                ))
                            }),
                    )
                    .into_any_element()
            }
            Role::Only | Role::Extra => Self::test_and_values(picked, palette, cx),
        }
    }

    fn change_picked(&mut self, change: impl FnOnce(&mut Picked), cx: &mut Context<Self>) {
        if let Some(picked) = self.column_pick_mut().and_then(|p| p.picked.as_mut()) {
            change(picked);
        }
        cx.notify();
    }

    fn test_and_values(picked: &Picked, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let under = if picked.testing {
            Self::tests(picked, palette, cx)
        } else if picked.kind == TestKind::InLast {
            let amount = picked.field.read(cx).text().trim().parse().unwrap_or(2);
            div().children(Unit::ALL.into_iter().map(|unit| {
                value_row(
                    unit.word(1),
                    unit.word(amount),
                    picked.unit == unit,
                    palette,
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.change_picked(|picked| picked.unit = unit, cx);
                }))
            }))
        } else if picked.kind.takes_value() {
            Self::common(picked, palette, cx)
        } else {
            div()
        };
        div()
            .pb(px(S1))
            .child(
                row()
                    .child(mark(None, palette.muted))
                    .child(
                        div()
                            .id("column-test")
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(S1))
                            .cursor_pointer()
                            .text_color(rgb(palette.muted))
                            .hover(|s| s.text_color(rgb(palette.work_text)))
                            .child(picked.kind.words(picked.family))
                            .child(crate::ui::icon(
                                crate::assets::Icon::ChevronDown,
                                12.,
                                palette.muted,
                            ))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.change_picked(|p| p.testing = !p.testing, cx);
                            })),
                    )
                    .when(picked.kind.takes_value(), |d| {
                        // An entity handle is a cheap reference.
                        d.child(div().flex_1().min_w_0().child(picked.field.clone()))
                    }),
            )
            .child(under)
            .into_any_element()
    }

    fn tests(picked: &Picked, palette: &Palette, cx: &Context<Self>) -> gpui::Div {
        let tests = picked
            .family
            .tests()
            .iter()
            // "is" takes several values itself.
            .filter(|kind| **kind != TestKind::OneOf);
        div().children(tests.map(|&kind| {
            let words = kind.words(picked.family);
            value_row(words, words, kind == picked.kind, palette).on_click(cx.listener(
                move |view, _, _, cx| {
                    view.change_picked(
                        |picked| {
                            picked.kind = kind;
                            picked.testing = false;
                        },
                        cx,
                    );
                },
            ))
        }))
    }

    fn common(picked: &Picked, palette: &Palette, cx: &Context<Self>) -> gpui::Div {
        let typed = picked.field.read(cx).text().trim();
        div().children(
            picked
                .common
                .iter()
                .enumerate()
                .map(|(at, (value, share))| {
                    let on = typed == &**value || picked.chosen.contains(value);
                    // The press's own copy of the value.
                    let taken = value.clone();
                    value_row(("column-common", at), value.to_string(), on, palette)
                        .debug_selector(move || format!("column-common-{at}"))
                        .child(share_said(*share, palette))
                        .on_click(cx.listener(move |view, _, _, cx| view.take_common(&taken, cx)))
                }),
        )
    }

    /// A common value pressed: chosen or let go for "is", typed otherwise.
    fn take_common(&mut self, value: &str, cx: &mut Context<Self>) {
        let Some(picked) = self.column_pick_mut().and_then(|p| p.picked.as_mut()) else {
            return;
        };
        if let Some(at) = picked.chosen.iter().position(|v| **v == *value) {
            picked.chosen.remove(at);
        } else if picked.kind == TestKind::Equals {
            picked.chosen.push(value.into());
        } else {
            picked
                .field
                .update(cx, |field, cx| field.set_text(value, cx));
        }
        cx.notify();
    }
}

/// How many of the rows have a value, at the end of its row.
pub(in crate::shell) fn share_said(share: f32, palette: &Palette) -> gpui::Div {
    div()
        .flex_none()
        .caption()
        .tabular()
        .text_color(rgb(palette.muted))
        .child(units::percent(share))
}

/// Whether a column can be used so.
fn suits(role: Role, choice: &Choice) -> bool {
    let family = Family::of(&choice.type_name);
    match role {
        Role::Show => !Sum::of(family).is_empty(),
        Role::Each | Role::Broken => family != Family::Json,
        Role::Only | Role::Extra => true,
    }
}

/// "One step away, in orders".
fn through_said(table: &Table) -> String {
    format!("One step away, in {}", table.name.table)
}
