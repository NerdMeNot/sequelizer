//! A chart beside a query's rows: where a result is a few narrow columns a
//! chart suits, the room they leave draws them. It is the Chart panel's own
//! drawing of the rows the grid holds, so nothing is read again; hidden, it
//! stays hidden in every window opened after.

use gpui::{Context, IntoElement, ParentElement, Styled, Window, div, prelude::*, px, rgb};

use super::assistant::view::DOCK;
use super::{Dock, Panel, QueryTab, Shell};
use crate::assets::Icon;
use crate::local::Local;
use crate::theme::Palette;
use crate::theme::size::{LIST, RAIL};
use crate::ui::{icon_button, tip};

/// The least a chart is worth drawing in.
const LEAST: f32 = 440.;
/// The least the rows are drawn in, however narrow.
const ROWS_LEAST: f32 = 280.;
/// Kept in the store once the chart is hidden.
const HIDDEN: &str = "query.chart_beside.off";

/// How wide the rows are drawn where `rows` is what they need of `panel`;
/// `None` where that leaves a chart too little.
fn split(rows: f32, panel: f32) -> Option<f32> {
    let rows = rows.max(ROWS_LEAST);
    (panel - rows >= LEAST).then_some(rows)
}

/// Whether it is drawn where there is room, as the person last had it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Beside {
    Shown,
    Hidden,
}

impl Beside {
    /// Shown, until the store says it was hidden.
    pub(super) fn kept(cx: &Context<Shell>) -> Self {
        let kept = cx.global::<Local>().ask(|store| store.setting(HIDDEN));
        cx.spawn(async move |shell, cx| {
            if !matches!(kept.await, Some(Ok(Some(_)))) {
                return;
            }
            shell
                .update(cx, |shell, cx| {
                    shell.chart_beside = Self::Hidden;
                    cx.notify();
                })
                // The window closed meanwhile.
                .ok();
        })
        .detach();
        Self::Shown
    }
}

impl Shell {
    /// The room the rows of a query have in `window`.
    pub(super) fn panel_width(&self, window: &Window) -> f32 {
        let list = if self.list_open { LIST } else { 0. };
        let dock = if self.dock == Dock::Assistant {
            DOCK
        } else {
            0.
        };
        f32::from(window.viewport_size().width) - RAIL - list - dock
    }

    /// How wide `tab`'s rows are where a chart suits them and there is room
    /// for it beside them.
    fn rows_beside(tab: &QueryTab, panel: f32, cx: &Context<Self>) -> Option<f32> {
        let alone = matches!(tab.panel, Panel::Result(_)) && !tab.batch.is_several();
        let rows = alone.then(|| tab.chart.read(cx).suits_beside())??;
        split(rows, panel)
    }

    /// The rows shown, with their chart beside them where there is room.
    pub(super) fn rows_and_chart(
        &self,
        tab: &QueryTab,
        panel: f32,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        // Entity handles are cheap references.
        let rows = tab.shown().clone();
        let beside =
            Self::rows_beside(tab, panel, cx).filter(|_| self.chart_beside == Beside::Shown);
        // The reader takes its place while it is open.
        let beside = beside.filter(|_| !self.reader.view.read(cx).is_open());
        let Some(width) = beside else {
            return rows.into_any_element();
        };
        div()
            .size_full()
            .flex()
            .child(div().w(px(width)).flex_none().h_full().child(rows))
            .child(
                div()
                    .debug_selector(|| "chart-beside".to_owned())
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .border_l_1()
                    .border_color(rgb(palette.line))
                    .child(tab.chart.clone()),
            )
            .into_any_element()
    }

    /// Hides the chart beside the rows, or shows it again.
    pub(super) fn beside_button(
        &self,
        tab: &QueryTab,
        panel: f32,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        Self::rows_beside(tab, panel, cx)?;
        let (ink, says) = match self.chart_beside {
            Beside::Hidden => (palette.muted, "Show the chart beside the rows"),
            Beside::Shown => (palette.accent, "Hide the chart beside the rows"),
        };
        Some(
            icon_button("chart-beside-toggle", Icon::Bars, ink, palette)
                .debug_selector(|| "chart-beside-toggle".to_owned())
                .tooltip(tip(says, None))
                .on_click(cx.listener(|shell, _, _, cx| shell.toggle_beside(cx))),
        )
    }

    fn toggle_beside(&mut self, cx: &mut Context<Self>) {
        let hidden = self.chart_beside == Beside::Shown;
        self.chart_beside = if hidden {
            Beside::Hidden
        } else {
            Beside::Shown
        };
        cx.global::<Local>().send(move |store| {
            let kept = if hidden {
                store.set_setting(HIDDEN, "yes")
            } else {
                store.forget_setting(HIDDEN)
            };
            // Not kept, it holds as long as the window.
            kept.ok();
        });
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chart_stands_beside_rows_only_with_room_for_both() {
        assert_eq!(split(300., 1_100.), Some(300.));
        assert_eq!(split(120., 1_100.), Some(ROWS_LEAST));
        assert_eq!(split(300., 700.), None);
        assert_eq!(split(900., 1_100.), None);
    }
}
