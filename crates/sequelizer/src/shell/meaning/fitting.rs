//! How this environment differs: a page to look at, not a list to clear.
//! What is known was mostly written on one environment and is used on the
//! others too; here is each line this one's own statistics speak against,
//! which answers here leave out, and how the rest was held against them.

use std::collections::BTreeSet;

use gpui::{
    AnyElement, Context, Div, Entity, IntoElement, ParentElement, SharedString, Stateful, Styled,
    Subscription, div, prelude::*, px, rgb,
};
use sequelizer_context::facts::Facts;
use sequelizer_context::fits::{self, Choice};
use sequelizer_context::{Catalog, Name};

use super::data::Known;
use super::differs::{Differs, DiffersEvent, Fits};
use super::page::card;
use super::{Meaning, MeaningEvent, fit};
use crate::assets::Icon;
use crate::theme::Palette;
use crate::theme::size::{CARD_ROW, ICON, PAGE, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon};
use crate::units;

/// Lines listed under a group opened; the rest are on their tables.
const LISTED: usize = 100;

/// A line this environment speaks against, not settled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Open {
    pub table: Name,
    pub key: Box<str>,
    title: SharedString,
    why: SharedString,
}

/// How the lines that are used here were held against it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Group {
    Agree,
    Said,
    Written,
    Unchecked,
}

impl Group {
    const ALL: [Self; 4] = [Self::Agree, Self::Said, Self::Written, Self::Unchecked];

    fn title(self, count: usize) -> String {
        let n = units::grouped(u64::try_from(count).unwrap_or(u64::MAX));
        match self {
            Self::Agree if count == 1 => "1 agrees".to_owned(),
            Self::Agree => format!("{n} agree"),
            Self::Said => format!("{n} you said something of, for here"),
            Self::Written => format!("{n} written here"),
            Self::Unchecked => format!("{n} couldn\u{2019}t be checked"),
        }
    }

    const fn under(self) -> &'static str {
        match self {
            Self::Agree => "Compared with where each was written, and nothing against it",
            Self::Said => "What you said holds on this environment alone",
            Self::Written => "There is nothing to compare them with",
            Self::Unchecked => {
                "Used all the same: where they were written, or what the column holds, isn\u{2019}t known"
            }
        }
    }

    const fn mark(self, palette: &Palette) -> (Icon, u32) {
        match self {
            Self::Agree => (Icon::Check, palette.ok),
            Self::Said | Self::Written => (Icon::Check, palette.muted),
            Self::Unchecked => (Icon::Question, palette.muted),
        }
    }

    const fn id(self) -> &'static str {
        match self {
            Self::Agree => "fitting-agree",
            Self::Said => "fitting-said",
            Self::Written => "fitting-written",
            Self::Unchecked => "fitting-unchecked",
        }
    }
}

/// A column with something said of it, and what that is.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Said {
    group: Group,
    table: Name,
    column: Box<str>,
    means: SharedString,
}

/// Everything the page says, worked out as what is known is read.
#[derive(Debug, Default, PartialEq, Eq)]
struct Lines {
    different: Vec<Open>,
    same: Vec<Said>,
}

fn lines(known: &Known, catalog: &Catalog, here: &str) -> Lines {
    let empty = Facts::default();
    let different = known
        .compared
        .fits
        .iter()
        .flat_map(|(table, fit)| {
            let facts = known.facts.get(table).unwrap_or(&empty);
            fits::unsettled(&fit.differences, &fit.choices)
                .into_iter()
                .map(move |difference| Open {
                    // The page's own copies: what is known may be read again.
                    table: table.clone(),
                    key: difference.key.clone(),
                    title: fits::line(difference, facts, table).into(),
                    why: format!("Here {}", difference.why).into(),
                })
        })
        .collect();
    let same = known
        .facts
        .iter()
        .filter_map(|(name, facts)| Some((catalog.get(name)?, facts)))
        .flat_map(|(table, facts)| {
            let own = table.columns.iter().filter_map(|column| {
                let said = facts.column(&column.name).filter(|said| !said.is_empty())?;
                let name = &table.name;
                let means = said.means.as_ref().map(ToString::to_string);
                Some(Said {
                    group: group(known, name, &column.name, here)?,
                    table: name.clone(),
                    column: column.name.clone(),
                    means: means.unwrap_or_default().into(),
                })
            });
            own.collect::<Vec<_>>()
        })
        .collect();
    Lines { different, same }
}

/// Where a column's line goes; `None` for one that isn't used here.
fn group(known: &Known, name: &Name, column: &str, here: &str) -> Option<Group> {
    match Fits::of(known, name, column, here) {
        Fits::Not { .. } => None,
        Fits::Here => Some(Group::Agree),
        Fits::Settled { .. } | Fits::Own { .. } => Some(Group::Said),
        Fits::AsWritten => {
            let mark = known.ledger.mark(name, &format!("means:{column}"));
            let written_on = mark.and_then(|mark| mark.environment);
            let was_here = written_on.is_some() && written_on == known.compared.here;
            Some(if was_here {
                Group::Written
            } else {
                Group::Unchecked
            })
        }
    }
}

/// The page, while it is open.
#[derive(Default)]
pub(super) struct Fitting {
    lines: Lines,
    /// The groups whose lines are listed.
    listed: BTreeSet<Group>,
    /// A line being looked at.
    differs: Option<(Entity<Differs>, Subscription)>,
}

impl Meaning {
    /// Whether there is another environment to differ from, or something
    /// was said for this one alone.
    pub(super) fn has_others(&self) -> bool {
        self.known.as_ref().is_some_and(|k| {
            let compared = &k.compared;
            compared.here.is_some() && (k.environments.len() > 1 || !compared.fits.is_empty())
        })
    }

    /// How many lines aren't used here.
    pub(in crate::shell) fn not_used(&self) -> usize {
        let fits = self.known.iter().flat_map(|k| k.compared.fits.values());
        fits.map(|fit| fits::unsettled(&fit.differences, &fit.choices).len())
            .sum()
    }

    pub(in crate::shell) fn open_fitting(&mut self, cx: &mut Context<Self>) {
        self.fitting = Some(Fitting::default());
        self.work_out_fitting();
        cx.notify();
    }

    #[cfg(test)]
    #[cfg(feature = "server-tests")]
    pub(in crate::shell) const fn is_checking(&self) -> bool {
        self.checking
    }

    fn close_fitting(&mut self, cx: &mut Context<Self>) {
        self.fitting = None;
        cx.notify();
    }

    /// Works the page out again, if it is open: what is known was read.
    pub(super) fn work_out_fitting(&mut self) {
        let here = self.environment();
        if let (Some(fitting), Some(known)) = (&mut self.fitting, &self.known) {
            fitting.lines = known
                .catalog
                .as_ref()
                .map_or_else(Lines::default, |catalog| lines(known, catalog, &here));
        }
    }

    /// Asks this environment's server for its statistics again.
    fn check_again(&mut self, cx: &mut Context<Self>) {
        let Some(known) = self.known.as_ref().filter(|_| !self.checking) else {
            return;
        };
        let now = std::time::SystemTime::now();
        let asked = known
            .catalog
            .as_ref()
            .and_then(|catalog| fit::wanted(catalog, &known.facts, None, None, now));
        if let Some(asked) = asked {
            self.comparing = true;
            self.checking = true;
            self.failed = None;
            cx.emit(MeaningEvent::Compare(asked));
            cx.notify();
        }
    }

    fn look_at(&mut self, at: usize, cx: &mut Context<Self>) {
        let (Some(fitting), Some(known)) = (&self.fitting, &self.known) else {
            return;
        };
        let Some(open) = fitting.lines.different.get(at) else {
            return;
        };
        let empty = Facts::default();
        let facts = known.facts.get(&open.table).unwrap_or(&empty);
        let found = known.compared.fits.get(&open.table).and_then(|fit| {
            let difference = fit.differences.iter().find(|d| d.key == open.key)?;
            Some((difference, fit.choices.get(&open.key)))
        });
        let Some(found) = found else { return };
        let dialog = Differs::new(known, facts, found, &self.environment(), cx.focus_handle());
        let dialog = cx.new(|_| dialog);
        // The answer's own copy of what it is about.
        let table = open.table.clone();
        let events = cx.subscribe(&dialog, move |meaning, _, event, cx| {
            if let DiffersEvent::Kept(line, choice) = event {
                // The store's job owns what was said.
                meaning.choose(&table, line, Choice::clone(choice), cx);
            }
            if let Some(fitting) = &mut meaning.fitting {
                fitting.differs = None;
            }
            cx.notify();
        });
        if let Some(fitting) = &mut self.fitting {
            fitting.differs = Some((dialog, events));
        }
        cx.notify();
    }

    fn list_group(&mut self, group: Group, cx: &mut Context<Self>) {
        if let Some(fitting) = &mut self.fitting {
            if !fitting.listed.remove(&group) {
                fitting.listed.insert(group);
            }
            cx.notify();
        }
    }

    pub(super) fn fitting_page(
        &self,
        fitting: &Fitting,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let here = self.environment();
        let note = if fitting.lines.different.is_empty() {
            "Nothing here speaks against what is written."
        } else {
            "Nothing here needs doing. If a difference matters, the answer that meets it asks you then."
        };
        let page = div()
            .id("meaning-fitting")
            .size_full()
            .overflow_y_scroll()
            .px(px(PAGE))
            .py(px(S4))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(self.fitting_head(&here, palette, cx))
            .when(!fitting.lines.different.is_empty(), |d| {
                d.child(different(&fitting.lines.different, &here, palette, cx))
            })
            .when(!fitting.lines.same.is_empty(), |d| {
                d.child(same(fitting, palette, cx))
            })
            .child(div().body().text_color(rgb(palette.muted)).child(note));
        div()
            .size_full()
            .relative()
            .child(page)
            // An entity handle is a cheap reference.
            .children(fitting.differs.as_ref().map(|(dialog, _)| dialog.clone()))
            .into_any_element()
    }

    fn fitting_head(&self, here: &str, palette: &Palette, cx: &Context<Self>) -> Div {
        let check = if self.checking {
            "Checking…"
        } else {
            "Check again"
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().headline().child(format!("How {here} differs")))
                    .child(div().body().text_color(rgb(palette.muted)).child(format!(
                        "What is written about {} is used here too, unless {here}\u{2019}s own data disagrees.",
                        self.place.database
                    ))),
            )
            .child(
                Button::new("fitting-history", "History")
                    .icon(Icon::History)
                    .kind(Kind::Quiet)
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| view.open_past(cx))),
            )
            .child(
                Button::new("fitting-check", check)
                    .icon(Icon::Retry)
                    .disabled(self.checking)
                    .render(palette)
                    .debug_selector(|| "fitting-check".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.check_again(cx))),
            )
            .child(
                Button::new("fitting-close", "Done")
                    .render(palette)
                    .debug_selector(|| "fitting-close".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| view.close_fitting(cx))),
            )
    }
}

/// A card's title, and how many lines it is about.
fn heading(title: &'static str, beside: String, palette: &Palette) -> Div {
    div()
        .h(px(CARD_ROW + S1))
        .px(px(S4))
        .flex()
        .items_center()
        .gap(px(S2))
        .child(div().body().semibold().child(title))
        .child(div().small().text_color(rgb(palette.muted)).child(beside))
}

/// A line of a card: its mark, what it is, and what goes with it.
fn line(
    (which, ink): (Icon, u32),
    title: SharedString,
    under: SharedString,
    palette: &Palette,
) -> Div {
    div()
        .px(px(S4))
        .py(px(S2))
        .flex()
        .items_center()
        .gap(px(S3))
        .border_t_1()
        .border_color(rgb(palette.line))
        .child(icon(which, ICON, ink))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(div().body().medium().child(title))
                .child(div().small().text_color(rgb(palette.muted)).child(under)),
        )
}

fn counted(count: usize) -> String {
    units::count(u64::try_from(count).unwrap_or(u64::MAX), "line", "lines")
}

fn different(open: &[Open], here: &str, palette: &Palette, cx: &Context<Meaning>) -> Div {
    let beside = format!("{}, not used in answers on {here}", counted(open.len()));
    card(palette)
        .child(heading("Different here", beside, palette))
        .children(open.iter().enumerate().map(|(at, open)| {
            let scales = (Icon::Scales, palette.muted);
            // Shared strings: cheap references.
            line(scales, open.title.clone(), open.why.clone(), palette).child(
                Button::new(("fitting-look", at), "Look at it")
                    .render(palette)
                    .debug_selector(move || format!("fitting-look-{at}"))
                    .on_click(cx.listener(move |view, _, _, cx| view.look_at(at, cx))),
            )
        }))
}

fn same(fitting: &Fitting, palette: &Palette, cx: &Context<Meaning>) -> Div {
    let same = &fitting.lines.same;
    let groups = Group::ALL.into_iter().filter_map(|group| {
        let own: Vec<&Said> = same.iter().filter(|said| said.group == group).collect();
        if own.is_empty() {
            return None;
        }
        let listed = fitting.listed.contains(&group);
        let mark = group.mark(palette);
        let head = line(
            mark,
            group.title(own.len()).into(),
            group.under().into(),
            palette,
        )
        .child(
            Button::new(group.id(), if listed { "Hide them" } else { "See them" })
                .kind(Kind::Quiet)
                .render(palette)
                .debug_selector(move || group.id().to_owned())
                .on_click(cx.listener(move |view, _, _, cx| view.list_group(group, cx))),
        );
        let more = own.len().saturating_sub(LISTED);
        let rows = own
            .into_iter()
            .take(LISTED)
            .enumerate()
            .filter(|_| listed)
            .map(|(at, said)| said_row((group.id(), at), said, palette, cx));
        Some(
            div()
                .child(head)
                .children(rows)
                .children((listed && more > 0).then(|| {
                    div()
                        .px(px(S4))
                        .py(px(S1))
                        .small()
                        .text_color(rgb(palette.muted))
                        .child(format!("and {} more", counted(more)))
                })),
        )
    });
    let beside = format!("{}, in use", counted(same.len()));
    card(palette)
        .child(heading("The same here", beside, palette))
        .children(groups)
}

/// One column's line, pressed for its table's Meaning.
fn said_row(
    (group, at): (&'static str, usize),
    said: &Said,
    palette: &Palette,
    cx: &Context<Meaning>,
) -> Stateful<Div> {
    // The event's own copy.
    let table = said.table.clone();
    div()
        .id(SharedString::from(format!("{group}-{at}")))
        .debug_selector(move || format!("{group}-{at}"))
        .py(px(S1))
        .pl(px(S4 + ICON + S3))
        .pr(px(S4))
        .flex()
        .gap(px(S3))
        .cursor_pointer()
        .hover(|row| row.bg(rgb(palette.hover)))
        .child(
            div()
                .w(px(NAMES))
                .flex_none()
                .truncate()
                .mono()
                .child(format!("{}.{}", said.table, said.column)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .body()
                .text_color(rgb(palette.muted))
                // A shared string: a cheap reference.
                .child(said.means.clone()),
        )
        .on_click(cx.listener(move |_, _, _, cx| {
            // The event's own copy.
            cx.emit(MeaningEvent::Open(table.clone()));
        }))
}

/// A column's name in full, in the lists.
const NAMES: f32 = 260.;
