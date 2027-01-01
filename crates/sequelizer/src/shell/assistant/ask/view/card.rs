//! An answer's card: the query waiting for Run, then what it returned,
//! turned between its drawing, its rows and its SQL, over the ways on.

use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, App, Div, Entity, IntoElement, ParentElement, SharedString, Stateful, Styled,
    WeakEntity, Window, anchored, deferred, div, prelude::*, px, rgb,
};
use sequelizer_context::ask::shape::Shape;
use sequelizer_engine::chart::Chart;
use sequelizer_engine::optimise::time_said;

use super::figures::figures;
use crate::assets::Icon;
use crate::charts;
use crate::motion::{Refresh, waiting as fading};
use crate::shell::assistant::about::{Onto, Origin};
use crate::shell::assistant::aged::Age;
use crate::shell::assistant::ask::{Asking, Face, Phase, Ran, Session};
use crate::shell::assistant::changed::Open;
use crate::shell::assistant::own::slow;
use crate::shell::assistant::steps::strip;
use crate::shell::assistant::{Assistant, AssistantEvent, Turn};
use crate::shell::questions::closer::{Take, offers_menu};
use crate::shell::questions::list::chart_icon;
use crate::shell::run_bar::save_button;
use crate::sideways::across;
use crate::theme::Palette;
use crate::theme::size::{HAIR, ICON, RADIUS, RADIUS_LARGE, RADIUS_SMALL, S2, S3, S4, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, button_shadow, icon, icon_button, tip};
use crate::units;

/// The query's lines shown before "Show all".
const SQL_LINES: usize = 10;
/// The rows shown in the card; Open in Query has the rest.
const ROWS: usize = 9;
/// The bars of a ranking drawn before "Show all"; one with only a few more
/// is drawn whole.
const BARS: usize = 10;
const BARS_WHOLE: usize = 12;
/// How tall an answer is drawn.
const DRAWN: f32 = 190.;
/// The height of a card's head, and of its foot.
const HEAD: f32 = 44.;
const FOOT: f32 = 48.;

fn many(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// A card's frame.
pub(in crate::shell::assistant) fn card(palette: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .overflow_hidden()
}

pub(in crate::shell::assistant) fn head(mark: Icon, name: String, palette: &Palette) -> Div {
    div()
        .h(px(HEAD))
        .pl(px(S4))
        .pr(px(S2))
        .flex()
        .items_center()
        .gap(px(S2))
        .child(icon(mark, ICON, palette.muted))
        .child(div().flex_1().min_w_0().truncate().semibold().child(name))
}

pub(in crate::shell::assistant) fn foot(palette: &Palette) -> Div {
    div()
        .min_h(px(FOOT))
        .px(px(S3))
        .flex()
        .items_center()
        .gap(px(TIGHT))
        .border_t_1()
        .border_color(rgb(palette.line))
}

/// What the foot says at its right.
pub(in crate::shell::assistant) fn beside(said: String, ink: u32) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_right()
        .small()
        .tabular()
        .text_color(rgb(ink))
        .child(said)
}

/// The query before it has run: what it says, and the ways on. It runs
/// only once the person presses.
pub(super) fn waiting(
    this: &WeakEntity<Assistant>,
    assistant: &Assistant,
    (index, asking): (usize, &Asking),
    newest: bool,
    palette: &Palette,
) -> Div {
    let Some(sql) = asking.sql.as_deref() else {
        return div();
    };
    let session = assistant.session.as_ref().filter(|_| newest);
    let name = card_name(&assistant.turns, index);
    let own = assistant
        .turns
        .get(index)
        .and_then(|turn| turn.own.as_ref());
    // What changes data is never run from here.
    let session = session.filter(|_| own.is_none_or(|own| !own.changes));
    let stays = session.is_some_and(|session| !session.runs());
    let shown = (asking.whole == Some(Face::Sql), assistant.dialect());
    div()
        .flex()
        .flex_col()
        .gap(px(S2))
        .child(
            card(palette)
                .child(head(Icon::Code, name, palette))
                .child(
                    div()
                        .px(px(S4))
                        .pb(px(S3))
                        .child(sql_lines(this, index, sql, shown, palette)),
                )
                .child(
                    if assistant.turns.get(index).is_some_and(|turn| turn.earlier) {
                        kept_foot(this, assistant, index, palette)
                    } else {
                        waiting_foot(this, (index, asking), session, palette)
                    },
                ),
        )
        .when(stays, |d| {
            d.child(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child("Your rows stay here. The model sees them only if you send them."),
            )
        })
}

/// Seconds since 1970; a clock set before it counts as then.
pub(in crate::shell::assistant) fn unix(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Under an answer from another day, whose rows were too many to keep:
/// when they were read, and the way to read them now.
fn kept_foot(
    this: &WeakEntity<Assistant>,
    assistant: &Assistant,
    index: usize,
    palette: &Palette,
) -> Div {
    let turn = assistant.turns.get(index);
    let read_at = turn
        .and_then(|turn| turn.ask.as_ref())
        .and_then(|asking| asking.read_at);
    let id = turn.map(|turn| turn.id);
    let again = WeakEntity::clone(this);
    let row = foot(palette).child(open_button(this, index, palette));
    let Some(read_at) = read_at else {
        return row.child(beside("Not run".to_owned(), palette.muted));
    };
    let ago = units::ago(unix(SystemTime::now()), unix(read_at));
    row.child(beside(format!("Read {ago}"), palette.muted))
        .child(
            Refresh::new(format!("ask-again-{index}"), "Read it again")
                .busy(assistant.is_reading_again())
                .on_click(move |_, _, cx| {
                    // The window closed meanwhile.
                    again
                        .update(cx, |assistant, cx| assistant.read_again(id, cx))
                        .ok();
                }),
        )
}

fn waiting_foot(
    this: &WeakEntity<Assistant>,
    (index, asking): (usize, &Asking),
    session: Option<&Session>,
    palette: &Palette,
) -> Div {
    let running = matches!(asking.phase, Phase::Running | Phase::Again);
    let (run, open, not) = (
        WeakEntity::clone(this),
        WeakEntity::clone(this),
        WeakEntity::clone(this),
    );
    let reads = asking
        .reads
        .map(|rows| format!("Reads about {}", units::count(rows, "row", "rows")));
    foot(palette)
        .when(session.is_some(), |row| {
            row.child(
                Button::new(("ask-run", index), "Run")
                    .kind(Kind::Primary)
                    .icon(Icon::Play)
                    .keys("⌘↵")
                    .disabled(running)
                    .render(palette)
                    .debug_selector(|| "ask-run".to_owned())
                    .on_click(move |_, _, cx| {
                        // The window closed meanwhile.
                        run.update(cx, Assistant::run_asked).ok();
                    }),
            )
        })
        .child(
            Button::new(("ask-open", index), "Open in Query")
                .icon(Icon::Code)
                .render(palette)
                .debug_selector(move || format!("ask-open-{index}"))
                .on_click(move |_, _, cx| {
                    open.update(cx, |assistant, cx| assistant.open_asked(index, cx))
                        // The window closed meanwhile.
                        .ok();
                }),
        )
        .when(session.is_some() && !running, |row| {
            row.child(
                Button::new(("ask-not", index), "Not this")
                    .kind(Kind::Quiet)
                    .icon(Icon::Close)
                    .render(palette)
                    .debug_selector(|| "ask-not".to_owned())
                    .on_click(move |_, _, cx| {
                        // The window closed meanwhile.
                        not.update(cx, Assistant::edit).ok();
                    }),
            )
        })
        .child(beside(reads.unwrap_or_default(), palette.muted))
}

/// The query's first lines, each kept on one line, and Show all.
fn sql_lines(
    this: &WeakEntity<Assistant>,
    index: usize,
    sql: &str,
    (open, dialect): (bool, sequelizer_sql::Dialect),
    palette: &Palette,
) -> Div {
    let lines = sql.lines().count();
    let shown = if open { lines } else { lines.min(SQL_LINES) };
    let more = WeakEntity::clone(this);
    div()
        .px(px(S3))
        .py(px(S2))
        .rounded(px(RADIUS))
        .small()
        .border_1()
        .border_color(rgb(palette.line))
        .bg(rgb(palette.page))
        .child(across(
            ("ask-sql-lines", index),
            div().children(crate::sql_text::lines(sql, dialect, shown, palette)),
        ))
        .when(lines > SQL_LINES, |d| {
            d.child(
                show_more(
                    ("ask-sql-more", index),
                    if open {
                        "Show less".to_owned()
                    } else {
                        format!("Show all {lines} lines")
                    },
                    palette,
                )
                .on_click(move |_, _, cx| {
                    more.update(cx, |assistant, cx| {
                        assistant.toggle_whole(index, Face::Sql, cx);
                    })
                    .ok();
                }),
            )
        })
}

/// The line under what is cut short, pressed for the rest.
fn show_more(id: (&'static str, usize), label: String, palette: &Palette) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.0.to_owned())
        .mt(px(S2))
        .caption()
        .text_color(rgb(palette.accent))
        .cursor_pointer()
        .child(label)
}

/// What the turn at `index` answers: its question, or, where it only
/// says something is so, the question before it, answered again.
pub(in crate::shell::assistant) fn asked(turns: &[Turn], index: usize) -> &str {
    turns
        .get(..=index)
        .unwrap_or_default()
        .iter()
        .rev()
        .find(|turn| turn.told.is_none() && turn.against.is_none())
        .or_else(|| turns.get(index))
        .map_or("", |turn| &*turn.question)
}

/// What an answer's marks show: the measure, and what it is told apart by,
/// the columns before it. `None` where its rows aren't drawn so.
fn measured(ran: &Ran) -> Option<(&str, &[Box<str>])> {
    let (Shape::Bars { label, measure, .. }
    | Shape::Series {
        time: label,
        measure,
        ..
    }) = &ran.shape
    else {
        return None;
    };
    let columns = &ran.listed.columns;
    let at = columns.iter().skip(1).position(|name| name == measure);
    let by = at.and_then(|at| columns.get(..=at));
    Some((measure, by.unwrap_or_else(|| std::slice::from_ref(label))))
}

/// What an answer is called: by what its rows measure, else by what was
/// asked.
pub(in crate::shell::assistant) fn title_of(ran: Option<&Ran>, question: &str) -> String {
    let Some((measure, by)) = ran.and_then(measured) else {
        return question
            .lines()
            .next()
            .unwrap_or_default()
            .trim_end_matches(['?', '.', ' '])
            .to_owned();
    };
    let by = match by {
        [rest @ .., last] if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        by => by.concat(),
    };
    let words = format!("{measure} by {by}").replace('_', " ");
    let mut letters = words.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

/// What the card of the turn at `index` is called: the name it was given,
/// else by what its rows measure, else by what was asked. One that measures
/// what an answer before it does (the same, of Pune alone) goes by the
/// title it came with, or by its question.
pub(in crate::shell::assistant) fn card_name(turns: &[Turn], index: usize) -> String {
    let turn = turns.get(index);
    let asking = turn.and_then(|turn| turn.ask.as_ref());
    if let Some(name) = asking.and_then(|asking| asking.name.as_ref()) {
        return name.to_string();
    }
    let ran = asking.and_then(|asking| asking.ran.as_ref());
    let shaped =
        ran.is_some_and(|ran| matches!(ran.shape, Shape::Bars { .. } | Shape::Series { .. }));
    if !shaped && turn.is_some_and(|turn| turn.own.is_some()) {
        // Its question is the SQL itself: no name.
        return "Your query".to_owned();
    }
    let title = asking.and_then(|asking| asking.title.as_deref());
    let question = title.unwrap_or_else(|| asked(turns, index));
    let shows = ran.and_then(measured);
    // The question of one's own query is its SQL: no name.
    let is_again = shows.is_some()
        && turn.is_some_and(|turn| turn.own.is_none())
        && turns.iter().take(index).any(|turn| {
            let ran = turn.ask.as_ref().and_then(|asking| asking.ran.as_ref());
            ran.and_then(measured) == shows
        });
    title_of(ran.filter(|_| !is_again), question)
}

/// An answer's mark: how its rows are drawn, or a query's.
pub(in crate::shell::assistant) fn mark_of(ran: Option<&Ran>) -> Icon {
    match ran {
        None => Icon::Code,
        Some(Ran {
            drawn: Some(drawn), ..
        }) => chart_icon(drawn.chart()),
        Some(ran) => match ran.shape {
            Shape::Figures(_) => Icon::Hash,
            Shape::Rows | Shape::Bars { .. } | Shape::Series { .. } => Icon::Table,
        },
    }
}

/// What an answer returned: its name, turned between its drawing, its rows
/// and its query, over the ways on. `looks` is whether Optimise can look
/// into a slow one here.
pub(super) fn answer(
    this: &WeakEntity<Assistant>,
    (index, name, age): (usize, String, Option<Div>),
    (asking, ran): (&Asking, &Ran),
    (dialect, about, looks, made_for): (
        sequelizer_sql::Dialect,
        Option<&Origin>,
        bool,
        Option<&SharedString>,
    ),
    palette: &Palette,
) -> Div {
    let (faces, shown) = asking.faces(ran);
    // Changed on the card, the next rows are on their way.
    let awaited = matches!(asking.phase, Phase::Running | Phase::Again);
    // The older they are, the paler: what was true then, not what is now.
    let strength = asking.age(SystemTime::now()).strength();
    let inset = || div().px(px(S4)).pb(px(S3));
    let body = match shown {
        Face::Chart => {
            inset()
                .opacity(strength)
                .children(drawing(this, index, (asking, ran), palette))
        }
        Face::Rows => div().opacity(strength).child(charts::first_rows(
            &format!("ask-rows-{index}"),
            &ran.listed,
            ROWS,
            &charts::Ways {
                press: Some(press(this, index)),
                sorted: None,
            },
            palette,
        )),
        Face::Sql => inset().child(sql_lines(
            this,
            index,
            asking.sql.as_deref().unwrap_or_default(),
            (asking.whole == Some(Face::Sql), dialect),
            palette,
        )),
    };
    let withheld = (!ran.withheld.is_empty()).then(|| {
        div()
            .px(px(S4))
            .pb(px(S2))
            .small()
            .text_color(rgb(palette.muted))
            .child(format!(
                "Kept back as personal: {}",
                ran.withheld.join(", ")
            ))
    });
    card(palette)
        .child(
            head(mark_of(Some(ran)), name, palette)
                .children(age)
                .children(
                    (shown == Face::Chart)
                        .then(|| chart_button(this, index, (asking, ran), palette))
                        .flatten(),
                )
                .child(copy_button(this, index, shown, palette))
                .child(face_switch(this, index, (faces, shown), palette)),
        )
        .children(changed_line(this, index, asking, palette))
        .child(if awaited {
            fading(("ask-awaited", index), body).into_any_element()
        } else {
            body.into_any_element()
        })
        .children(withheld)
        .children(outlier(this, index, (asking, ran, shown), palette))
        .children(asking.changed.as_ref().map(|why| {
            // A handle on the view, which draws itself.
            div().px(px(S4)).pb(px(S3)).child(Entity::clone(why))
        }))
        .child(match about {
            Some(Origin::Tile(_)) if asking.board.is_none() => {
                tile_foot(this, index, (asking, ran, shown), looks, palette)
            }
            _ => {
                let home = match about.filter(|_| asking.kept.is_none()) {
                    Some(Origin::Question(_)) => Some("Use it in the question"),
                    Some(Origin::Query(Some(_))) => Some("Use it in the query"),
                    _ => None,
                };
                answer_foot(
                    this,
                    (index, home, made_for),
                    (asking, ran, shown),
                    looks,
                    palette,
                )
            }
        })
}

/// What is far from the rest on the chart, and the press to say why.
fn outlier(
    this: &WeakEntity<Assistant>,
    index: usize,
    (asking, ran, shown): (&Asking, &Ran, Face),
    palette: &Palette,
) -> Option<Div> {
    let ready = shown == Face::Chart && asking.phase == Phase::Done && asking.changed.is_none();
    let (at, said) = ran.drawn.as_ref().filter(|_| ready)?.outlier()?;
    let this = WeakEntity::clone(this);
    let line =
        crate::shell::why::outlier_line(("why-outlier", index), said, palette, move |_, cx| {
            this.update(cx, |assistant, cx| assistant.ask_outlier(index, at, cx))
                // The window closed meanwhile.
                .ok();
        });
    Some(line.px(px(S4)).pb(px(S3)))
}

/// The rows drawn: one figure large, or the chart that suits them.
fn drawing(
    this: &WeakEntity<Assistant>,
    index: usize,
    (asking, ran): (&Asking, &Ran),
    palette: &Palette,
) -> Option<AnyElement> {
    let id = format!("ask-drawn-{index}");
    if let (Shape::Figures(shown), None) = (&ran.shape, &ran.drawn) {
        let press = press(this, index);
        return Some(figures(&id, shown, (ran, &press), palette).into_any_element());
    }
    let drawn = ran.drawn.as_ref()?;
    let Some(all) = drawn.ranked().filter(|all| *all > BARS_WHOLE) else {
        // A pivot table that is short enough to read whole takes its height.
        let press = press(this, index);
        let whole = drawn.leading(&id, BARS_WHOLE, Some(&press), palette);
        return whole.or_else(|| drawn.view(&id, DRAWN, Some(&press), palette));
    };
    let (shown, label) = if asking.whole == Some(Face::Chart) {
        (all, "Show less".to_owned())
    } else {
        (BARS, format!("Show all {all}"))
    };
    let more = WeakEntity::clone(this);
    let bars = drawn.leading(&id, shown, Some(&press(this, index)), palette);
    let bars = div().children(bars).child(
        show_more(("ask-bars-more", index), label, palette).on_click(move |_, _, cx| {
            more.update(cx, |assistant, cx| {
                assistant.toggle_whole(index, Face::Chart, cx);
            })
            // The window closed meanwhile.
            .ok();
        }),
    );
    Some(bars.into_any_element())
}

/// What a press on the answer does: offers what can be done with it.
fn press(this: &WeakEntity<Assistant>, index: usize) -> charts::Press {
    let this = WeakEntity::clone(this);
    Rc::new(move |pressed, at, _: &mut Window, cx: &mut App| {
        this.update(cx, |assistant, cx| {
            assistant.press_answer(index, pressed, at, cx);
        })
        // The window closed meanwhile.
        .ok();
    })
}

/// The menu of what was pressed, where it was. A press beside it only
/// closes it.
pub(super) fn offered(this: &WeakEntity<Assistant>, open: &Open, palette: &Palette) -> Div {
    let (take, close) = (WeakEntity::clone(this), WeakEntity::clone(this));
    let take: Take = Rc::new(move |at, window, cx| {
        take.update(cx, |assistant, cx| assistant.take_offer(at, window, cx))
            // The window closed meanwhile.
            .ok();
    });
    let menu = offers_menu(&open.offers, palette, &take)
        .debug_selector(|| "answer-offers".to_owned())
        .on_mouse_down_out(move |_, _, cx| {
            cx.stop_propagation();
            close
                .update(cx, Assistant::close_offers)
                // The window closed meanwhile.
                .ok();
        });
    let menu = anchored().snap_to_window().position(open.at).child(menu);
    div().absolute().child(deferred(menu).with_priority(1))
}

/// What the person changed on the card, and the way back.
fn changed_line(
    this: &WeakEntity<Assistant>,
    index: usize,
    asking: &Asking,
    palette: &Palette,
) -> Option<Div> {
    let said = format!("You changed it: {}", asking.changes()?);
    let undo = WeakEntity::clone(this);
    let reading = asking.phase != Phase::Done;
    let line = div().px(px(S4)).pb(px(S2)).flex().items_center();
    let words = div().min_w_0().truncate().child(said);
    let back = Button::new(("ask-undo", index), "Undo")
        .kind(Kind::Quiet)
        .small()
        .disabled(reading)
        .render(palette)
        .debug_selector(move || format!("ask-undo-{index}"))
        .on_click(move |_, _, cx| {
            undo.update(cx, |assistant, cx| assistant.undo_change(index, cx))
                // The window closed meanwhile.
                .ok();
        });
    Some(
        line.gap(px(S2))
            .small()
            .text_color(rgb(palette.muted))
            .child(words)
            .child(back),
    )
}

/// Which chart it is; pressed, the others that can draw these rows. Its
/// mark alone where the head has to say how old they are.
fn chart_button(
    this: &WeakEntity<Assistant>,
    index: usize,
    (asking, ran): (&Asking, &Ran),
    palette: &Palette,
) -> Option<impl IntoElement + use<>> {
    let charts = ran.charts(asking.look.as_ref());
    let now = ran
        .drawn
        .as_ref()
        .map_or(Chart::Figure, |drawn| drawn.chart());
    charts.iter().any(|chart| *chart != now).then(|| {
        let this = WeakEntity::clone(this);
        let id = ("ask-charts", index);
        let button = if asking.age(SystemTime::now()) == Age::Old {
            icon_button(id, chart_icon(now), palette.muted, palette)
        } else {
            Button::new(id, now.name())
                .icon(chart_icon(now))
                .kind(Kind::Quiet)
                .small()
                .menu()
                .disabled(asking.phase != Phase::Done)
                .render(palette)
        };
        button
            .debug_selector(move || format!("ask-charts-{index}"))
            .tooltip(tip("Draw it another way", None))
            .on_click(move |event, _, cx| {
                this.update(cx, |assistant, cx| {
                    assistant.offer_charts(index, event.position(), cx);
                })
                // The window closed meanwhile.
                .ok();
            })
    })
}

/// Copies what the card shows.
fn copy_button(
    this: &WeakEntity<Assistant>,
    index: usize,
    shown: Face,
    palette: &Palette,
) -> impl IntoElement {
    let this = WeakEntity::clone(this);
    let sql = shown == Face::Sql;
    let does = if sql { "Copy the SQL" } else { "Copy the rows" };
    icon_button(("ask-copy", index), Icon::Copy, palette.muted, palette)
        .tooltip(tip(does, None))
        .on_click(move |_, _, cx| {
            if let Some(assistant) = this.upgrade() {
                assistant.read(cx).copy_asked(index, !sql, cx);
            }
        })
}

/// Chart, Rows, SQL: the one shown raised on the track.
fn face_switch(
    this: &WeakEntity<Assistant>,
    index: usize,
    (faces, shown): (&'static [Face], Face),
    palette: &Palette,
) -> Div {
    div()
        .flex_none()
        .flex()
        .p(px(HAIR))
        .rounded(px(RADIUS))
        .bg(rgb(palette.hover_side))
        .children(faces.iter().enumerate().map(|(at, &face)| {
            let this = WeakEntity::clone(this);
            let on = face == shown;
            let strong = palette.work_text;
            let name = match face {
                Face::Chart => "Chart",
                Face::Rows => "Rows",
                Face::Sql => "SQL",
            };
            div()
                .id(("ask-face", index * 10 + at))
                .debug_selector(move || format!("ask-face-{index}-{name}"))
                .h(px(22.))
                .px(px(S2))
                .flex()
                .items_center()
                .rounded(px(RADIUS_SMALL))
                .small()
                .cursor_pointer()
                .when(on, |d| {
                    d.bg(rgb(palette.work)).shadow(button_shadow(palette))
                })
                .when(!on, |d| {
                    d.text_color(rgb(palette.muted))
                        .hover(move |s| s.text_color(rgb(strong)))
                })
                .child(name)
                .on_click(move |_, _, cx| {
                    this.update(cx, |assistant, cx| assistant.turn_card(index, face, cx))
                        .ok();
                })
        }))
}

/// Puts the answer on a dashboard, the one it was asked for where there is
/// one, or leads to the one it is on.
fn put_button(
    this: &WeakEntity<Assistant>,
    index: usize,
    (board, made_for): (Option<&(i64, SharedString)>, Option<&SharedString>),
    kept: Option<i64>,
    palette: &Palette,
) -> impl IntoElement + use<> {
    let put = WeakEntity::clone(this);
    let shown = board.map(|(id, _)| *id).zip(kept);
    let (label, mark, kind) = match (board, made_for) {
        (Some((_, name)), _) => (format!("On {name}").into(), Icon::Check, Kind::Secondary),
        (None, Some(name)) => (format!("Put on {name}").into(), Icon::Plus, Kind::Primary),
        (None, None) => (
            SharedString::from("Add to dashboard"),
            Icon::Overview,
            Kind::Secondary,
        ),
    };
    Button::new(("ask-put", index), label)
        .icon(mark)
        .kind(kind)
        .render(palette)
        .debug_selector(move || format!("ask-put-{index}"))
        .on_click(move |_, _, cx| {
            put.update(cx, |assistant, cx| {
                let turn = assistant.turns.get(index).map(|turn| turn.id);
                if let Some(event) = shown
                    .map(|(id, question)| AssistantEvent::Dashboard(id, question))
                    .or_else(|| turn.map(AssistantEvent::Put))
                {
                    cx.emit(event);
                }
            })
            // The window closed meanwhile.
            .ok();
        })
}

/// The ways on from an answer about a dashboard's tile: onto the
/// dashboard, in its place or beside it.
fn tile_foot(
    this: &WeakEntity<Assistant>,
    index: usize,
    (asking, ran, shown): (&Asking, &Ran, Face),
    looks: bool,
    palette: &Palette,
) -> Div {
    let onto = |label: &'static str, mark: Icon, onto: Onto| {
        let this = WeakEntity::clone(this);
        let kind = if onto == Onto::Instead {
            Kind::Primary
        } else {
            Kind::Secondary
        };
        Button::new((label, index), label)
            .icon(mark)
            .kind(kind)
            .render(palette)
            .on_click(move |_, _, cx| {
                this.update(cx, |assistant, cx| {
                    if let Some(turn) = assistant.turns.get(index).map(|turn| turn.id) {
                        cx.emit(AssistantEvent::OnTile(turn, onto));
                    }
                })
                // The window closed meanwhile.
                .ok();
            })
    };
    foot(palette)
        .child(
            onto("Replace the tile", Icon::Overview, Onto::Instead)
                .debug_selector(move || format!("ask-instead-{index}")),
        )
        .child(
            onto("Add beside it", Icon::Plus, Onto::Beside)
                .debug_selector(move || format!("ask-beside-{index}")),
        )
        .child(open_button(this, index, palette))
        .child(took_said(this, index, (asking, ran, shown), looks, palette))
}

fn open_button(this: &WeakEntity<Assistant>, index: usize, palette: &Palette) -> impl IntoElement {
    let this = WeakEntity::clone(this);
    Button::new(("ask-rows-open", index), "Open in Query")
        .icon(Icon::Code)
        .render(palette)
        .debug_selector(move || format!("ask-open-{index}"))
        .on_click(move |_, _, cx| {
            this.update(cx, |assistant, cx| assistant.open_asked(index, cx))
                // The window closed meanwhile.
                .ok();
        })
}

/// How long it took and what it holds. That it was slow, before anything:
/// pressed, Optimise looks into it; and what it took before, once its query
/// was written another way.
fn took_said(
    this: &WeakEntity<Assistant>,
    index: usize,
    (asking, ran, shown): (&Asking, &Ran, Face),
    looks: bool,
    palette: &Palette,
) -> Div {
    let was = asking.was_ms.filter(|was| *was > ran.ms);
    if let Some(was) = was {
        let said = format!("{}, was {}", took(ran.ms), took(was));
        return div()
            .flex_1()
            .flex()
            .justify_end()
            .child(gauged(said, palette.ok));
    }
    if !looks || !ran.slow() || shown == Face::Rows {
        let said = if asking.moved_on && shown != Face::Rows {
            format!("Changed since the words above · {}", took(ran.ms))
        } else {
            held(ran, shown)
        };
        return beside(said, palette.muted);
    }
    let look = WeakEntity::clone(this);
    let hover = palette.hover_side;
    div().flex_1().flex().justify_end().child(
        gauged(format!("Slow: {}", took(ran.ms)), palette.warning)
            .id(("ask-slow", index))
            .debug_selector(move || format!("ask-slow-{index}"))
            .cursor_pointer()
            .hover(move |d| d.bg(rgb(hover)))
            .tooltip(tip("See whether it could be faster", None))
            .on_click(move |_, _, cx| {
                look.update(cx, |assistant, cx| {
                    if let Some(answer) = slow(&assistant.turns, index) {
                        cx.emit(AssistantEvent::Slow(answer));
                    }
                })
                // The window closed meanwhile.
                .ok();
            }),
    )
}

/// How long, beside Optimise's own mark.
fn gauged(said: String, ink: u32) -> Div {
    div()
        .flex_none()
        .h(px(28.))
        .px(px(S2))
        .rounded(px(RADIUS_SMALL))
        .flex()
        .items_center()
        .gap(px(TIGHT))
        .tabular()
        .text_color(rgb(ink))
        .child(icon(Icon::Gauge, ICON, ink))
        .child(said)
}

/// The ways on from an answer, and in a few words what it holds and how
/// long it took.
fn answer_foot(
    this: &WeakEntity<Assistant>,
    (index, home, made_for): (usize, Option<&'static str>, Option<&SharedString>),
    (asking, ran, shown): (&Asking, &Ran, Face),
    looks: bool,
    palette: &Palette,
) -> Div {
    let keep = WeakEntity::clone(this);
    let kept = asking.kept.as_ref().map(|(id, _)| *id);
    let home = home.map(|label| {
        let this = WeakEntity::clone(this);
        Button::new(("ask-home", index), label)
            .kind(Kind::Primary)
            .icon(Icon::Back)
            .render(palette)
            .debug_selector(move || format!("ask-home-{index}"))
            .on_click(move |_, _, cx| {
                this.update(cx, |assistant, cx| {
                    if let Some(turn) = assistant.turns.get(index) {
                        cx.emit(AssistantEvent::Home(turn.id));
                    }
                })
                // The window closed meanwhile.
                .ok();
            })
    });
    // Its own place first: then a dashboard is a step further.
    let elsewhere = home.is_none();
    let put = elsewhere.then(|| {
        let board = asking.board.as_ref();
        put_button(this, index, (board, made_for), kept, palette)
    });
    // Asked for, for a dashboard: that comes first.
    let (first, last) = if made_for.is_some() {
        (put, None)
    } else {
        (None, put)
    };
    foot(palette)
        .children(home)
        .children(first)
        .child(open_button(this, index, palette))
        .child(
            save_button(("ask-keep", index), kept)
                .render(palette)
                .debug_selector(move || format!("ask-keep-{index}"))
                .on_click(move |_, _, cx| {
                    keep.update(cx, |assistant, cx| {
                        let turn = assistant.turns.get(index).map(|turn| turn.id);
                        if let Some(event) = kept
                            .map(AssistantEvent::Question)
                            .or_else(|| turn.map(AssistantEvent::Keep))
                        {
                            cx.emit(event);
                        }
                    })
                    // The window closed meanwhile.
                    .ok();
                }),
        )
        .children(last)
        .child(took_said(this, index, (asking, ran, shown), looks, palette))
}

fn took(ms: u64) -> String {
    time_said(std::time::Duration::from_millis(ms).as_secs_f64() * 1_000.)
}

/// "519 refunds · 84 ms", "You ran it · 96 ms", or how many of the rows
/// are listed.
fn held(ran: &Ran, shown: Face) -> String {
    let all = ran.listed.rows.len();
    if shown == Face::Rows && (all > ROWS || ran.more) {
        let first = all.min(ROWS);
        return if ran.more {
            format!("First {first} of more than {}", units::grouped(many(all)))
        } else {
            format!("First {first} of {}", units::grouped(many(all)))
        };
    }
    let what = if ran.by_you {
        "You ran it".to_owned()
    } else {
        ran.drawn
            .as_ref()
            .and_then(|drawn| drawn.headline.as_ref())
            .map_or_else(
                || units::count(many(all), "row", "rows"),
                ToString::to_string,
            )
    };
    format!("{what} · {}", took(ran.ms))
}

/// Under rows no model has seen: the person may send them.
pub(super) fn only_you(
    this: &WeakEntity<Assistant>,
    index: usize,
    ran: &Ran,
    palette: &Palette,
) -> Div {
    let this = WeakEntity::clone(this);
    let said = match ran.listed.rows.len() {
        1 => "Only you have seen this row.".to_owned(),
        rows => format!(
            "Only you have seen these {} rows.",
            units::grouped(many(rows))
        ),
    };
    strip(Icon::Lock, said.into(), palette).child(
        Button::new(("ask-explain", index), "Ask it to explain them")
            .icon(Icon::ArrowUp)
            .render(palette)
            .debug_selector(|| "ask-explain".to_owned())
            .on_click(move |_, _, cx| {
                // The window closed meanwhile.
                this.update(cx, Assistant::explain_rows).ok();
            }),
    )
}

#[cfg(test)]
mod tests {
    use super::{Shape, card_name, held, title_of};
    use crate::charts::Listed;
    use crate::shell::assistant::Turn;
    use crate::shell::assistant::ask::{Asking, Face, Ran};

    fn ran(shape: Shape) -> Ran {
        Ran {
            shape,
            ..Ran::of(Listed::new(Vec::new(), Vec::new()), 1)
        }
    }

    #[test]
    fn a_foot_says_what_adds_up_who_ran_it_or_how_many_are_listed() {
        let rows = |n: usize| {
            let rows = (0..n)
                .map(|at| Box::from([Some(format!("Reason {at}").into()), Some("2".into())]))
                .collect();
            Ran::of(
                Listed::new(vec!["reason".into(), "refunds".into()], rows),
                84,
            )
        };
        assert_eq!(held(&rows(3), Face::Chart), "6 refunds · 84 ms");
        let mine = Ran {
            by_you: true,
            ..rows(3)
        };
        assert_eq!(held(&mine, Face::Chart), "You ran it · 84 ms");
        assert_eq!(held(&rows(12), Face::Rows), "First 9 of 12");
        let more = Ran {
            more: true,
            ..rows(12)
        };
        assert_eq!(held(&more, Face::Rows), "First 9 of more than 12");
    }

    #[test]
    fn an_answer_is_named_by_what_it_measures_or_by_its_question() {
        let bars = ran(Shape::Bars {
            label: "refund_reason".into(),
            measure: "refunds".into(),
            items: Vec::new(),
        });
        assert_eq!(title_of(Some(&bars), "Why?"), "Refunds by refund reason");
        let split = |columns: &[&str]| Ran {
            shape: Shape::Series {
                time: "month".into(),
                measure: "sales".into(),
                points: Vec::new(),
                unusual: Vec::new(),
            },
            ..Ran::of(
                Listed::new(
                    columns.iter().map(|&name| name.into()).collect(),
                    Vec::new(),
                ),
                1,
            )
        };
        let called = |columns: &[&str]| title_of(Some(&split(columns)), "Why?");
        assert_eq!(called(&["month", "sales"]), "Sales by month");
        assert_eq!(
            called(&["month", "city", "sales"]),
            "Sales by month and city"
        );
        assert_eq!(
            called(&["month", "city", "status", "sales", "orders"]),
            "Sales by month, city and status"
        );
        let rows = ran(Shape::Rows);
        assert_eq!(
            title_of(Some(&rows), "Which orders?\nToday"),
            "Which orders"
        );
        assert_eq!(title_of(None, "Late orders."), "Late orders");
    }

    #[test]
    fn an_answer_that_measures_the_same_again_goes_by_its_own_words() {
        let turn = |id, question: &str, title: Option<&str>| {
            let mut turn = Turn::new(id, question);
            let mut asking = Asking::new();
            asking.title = title.map(Into::into);
            asking.ran = Some(ran(Shape::Bars {
                label: "customer".into(),
                measure: "total_spent".into(),
                items: Vec::new(),
            }));
            turn.ask = Some(asking);
            turn
        };
        let turns = [
            turn(1, "Who bought the most?", Some("Top customers")),
            turn(2, "Only from Pune", Some("Top customers in Pune")),
            turn(3, "Leave out refunds.", None),
        ];
        let names = [0, 1, 2].map(|at| card_name(&turns, at));
        assert_eq!(
            names,
            [
                "Total spent by customer",
                "Top customers in Pune",
                "Leave out refunds"
            ]
        );
    }

    #[test]
    fn a_card_opens_on_its_drawing_and_stays_where_it_was_turned() {
        let figures = ran(Shape::Figures(Vec::new()));
        let mut asking = Asking::new();
        assert_eq!(asking.faces(&figures).1, Face::Chart);
        asking.face = Some(Face::Sql);
        assert_eq!(asking.faces(&figures).1, Face::Sql);
        // Rows with no shape have no drawing to turn to.
        asking.face = Some(Face::Chart);
        let (faces, shown) = asking.faces(&ran(Shape::Rows));
        assert_eq!((faces.len(), shown), (2, Face::Rows));
    }
}
