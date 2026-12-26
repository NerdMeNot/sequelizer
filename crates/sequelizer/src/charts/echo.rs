//! The same day, month or name on every chart of the window while the
//! pointer rests on it in one: March lit in each tile, with its figure.
//! One state, the pointer's, gone as it moves on.

use std::rc::Rc;

use gpui::{
    App, Div, Global, IntoElement, RenderOnce, SharedString, Stateful, Window, WindowId, div,
    prelude::*, px, relative, rgb, rgba,
};
use sequelizer_context::ask::Day;
use sequelizer_context::ask::period::Stretches;

use super::marks::faint;
use crate::theme;
use crate::theme::size::{HAIR, RADIUS_SMALL, S1};
use crate::theme::ty::Type as _;
use crate::units::px_of;

/// How strongly the same place is lit on the others.
const LIT: u32 = 0x26;

/// What the pointer is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Pointed {
    /// The first and last day of a mark.
    Time(Day, Day),
    Named(SharedString),
}

#[derive(Default)]
struct Pointer(Option<(WindowId, SharedString, Pointed)>);

impl Global for Pointer {}

/// `mark` of the chart `chart` says what it is while the pointer is on it.
pub(super) fn pointing(mark: Stateful<Div>, chart: &str, what: Option<Pointed>) -> Stateful<Div> {
    let Some(what) = what else {
        return mark;
    };
    let chart = SharedString::from(chart.to_owned());
    mark.on_hover(move |on, window, cx| {
        let here = window.window_handle().window_id();
        let pointer = cx.default_global::<Pointer>();
        let now = Some((here, chart.clone(), what.clone())); // cheap shared strings
        if *on {
            pointer.0 = now;
        } else if pointer.0 == now {
            pointer.0 = None;
        } else {
            return; // the pointer is on the next one already
        }
        window.refresh();
    })
}

/// What the pointer is on in another chart than `chart`.
fn elsewhere<'a>(chart: &SharedString, window: &Window, cx: &'a App) -> Option<&'a Pointed> {
    let (on, of, what) = cx.try_global::<Pointer>()?.0.as_ref()?;
    (*on == window.window_handle().window_id() && of != chart).then_some(what)
}

/// The marks of a chart over time that are of the days pointed at.
#[derive(IntoElement)]
pub(super) struct SameTime {
    pub chart: SharedString,
    pub along: Rc<Stretches>,
    /// Each mark's figure, where the chart has one of each.
    pub said: Rc<[SharedString]>,
}

impl RenderOnce for SameTime {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = theme::palette(cx);
        let lit = match elsewhere(&self.chart, window, cx) {
            Some(Pointed::Time(from, last)) => self.along.marks(*from, *last),
            _ => None,
        };
        let all = px_of(self.along.len().max(1));
        let lit = lit.map(|marks| {
            // Of one mark its figure is said; of several there is no one.
            let said = Some(&marks).filter(|marks| marks.len() == 1);
            let said = said.and_then(|marks| self.said.get(marks.start)).cloned();
            let said = said.filter(|said| !said.is_empty());
            let chart = self.chart.clone(); // a cheap shared string
            div()
                .debug_selector(move || format!("same-{chart}"))
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(px_of(marks.start) / all))
                .w(relative(px_of(marks.len()) / all))
                .bg(rgba(faint(palette.accent, LIT)))
                .flex()
                .justify_center()
                .items_start()
                .children(said.map(|said| {
                    div()
                        .flex_none()
                        .px(px(S1))
                        .mt(px(HAIR))
                        .rounded(px(RADIUS_SMALL))
                        .bg(rgb(palette.work))
                        .caption()
                        .semibold()
                        .tabular()
                        .whitespace_nowrap()
                        .child(said)
                }))
        });
        div().absolute().inset_0().children(lit)
    }
}

/// The ground of a named mark, lit while its name is pointed at.
#[derive(IntoElement)]
pub(super) struct SameName {
    pub chart: SharedString,
    pub name: SharedString,
}

impl RenderOnce for SameName {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = theme::palette(cx);
        let same = matches!(
            elsewhere(&self.chart, window, cx),
            Some(Pointed::Named(name)) if *name == self.name
        );
        div()
            .absolute()
            .top(px(-HAIR))
            .bottom(px(-HAIR))
            .left(px(-S1))
            .right(px(-S1))
            .rounded(px(RADIUS_SMALL))
            .when(same, |d| d.bg(rgba(faint(palette.accent, LIT))))
    }
}
