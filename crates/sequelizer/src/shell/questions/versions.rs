//! A question's versions: each with what changed, and its SQL beside
//! today's.

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, SharedString, Styled, div, prelude::*,
    px, rgb,
};
use sequelizer_context::knowledge::{Line, diff};
use sequelizer_sql::Dialect;
use sequelizer_store::Version;

use super::list::seconds;
use super::page::head;
use super::{Open, Questions};
use crate::assets::Icon;
use crate::sideways::{Across, across};
use crate::sql_text;
use crate::theme::Palette;
use crate::theme::size::{PAGE, RADIUS_LARGE, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::Button;
use crate::units;

/// A version's number, before what changed in it.
const NUMBER: f32 = 54.;
/// The least height of a version's SQL, so picking another moves little.
const SIDE_LEAST: f32 = 240.;
/// The most lines of SQL drawn: longer ones are read in Query.
const LINES: usize = 400;

impl Questions {
    pub(super) fn open_versions(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            // The one before today's, or today's where it is the only one.
            open.beside = open
                .versions
                .get(1)
                .or_else(|| open.versions.first())
                .map(|version| version.number);
        }
        cx.notify();
    }

    /// Version `number` becomes the newest, and answers.
    fn use_version(&self, number: u32, cx: &Context<Self>) {
        let Some(id) = self
            .open
            .as_ref()
            .and_then(|open| open.kept.as_ref())
            .map(|kept| kept.id)
        else {
            return;
        };
        self.keep(
            move |store, _| store.bring_back_question(id, number),
            move |view, done, cx| match done {
                Ok(_) => {
                    if let Some(open) = &mut view.open {
                        open.beside = None;
                    }
                    view.read_versions(id, true, cx);
                }
                Err(reason) => view.trouble(reason),
            },
            cx,
        );
    }

    pub(super) fn versions_page(
        open: &Open,
        beside: u32,
        dialect: Dialect,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (name, answers) = open.kept.as_ref().map_or_else(Default::default, |kept| {
            (kept.name.to_string(), kept.answers.to_string())
        });
        let now = seconds(std::time::SystemTime::now());
        let rows = open.versions.iter().enumerate().map(|(at, version)| {
            Self::version_row(version, at == 0, version.number == beside, now, palette, cx)
        });
        div()
            .id("versions")
            .size_full()
            .overflow_y_scroll()
            .child(
                head(name, answers, palette).child(
                    Button::new("versions-back", "Back to the question")
                        .icon(Icon::ChevronLeft)
                        .render(palette)
                        .debug_selector(|| "versions-back".to_owned())
                        .on_click(cx.listener(|view, _, _, cx| {
                            if let Some(open) = &mut view.open {
                                open.beside = None;
                            }
                            cx.notify();
                        })),
                ),
            )
            .child(
                div()
                    .px(px(PAGE))
                    .pb(px(PAGE))
                    .flex()
                    .flex_col()
                    .gap(px(S3))
                    .child(card(palette).children(rows))
                    .child(sides(open, beside, dialect, palette)),
            )
            .into_any_element()
    }

    fn version_row(
        version: &Version,
        newest: bool,
        on: bool,
        now: u64,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let number = version.number;
        let title = if newest {
            "Now".to_owned()
        } else {
            number.to_string()
        };
        let use_it = || {
            Button::new(("use-version", u64::from(number)), "Use this one")
                .render(palette)
                .debug_selector(move || format!("use-version-{number}"))
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.use_version(number, cx);
                }))
        };
        div()
            .id(("version", u64::from(number)))
            .debug_selector(move || format!("version-{number}"))
            .px(px(S4))
            .py(px(S2))
            .flex()
            .items_center()
            .when(!newest, |d| d.border_t_1().border_color(rgb(palette.line)))
            .cursor_pointer()
            .when(on && !newest, |d| d.bg(rgb(palette.tree)))
            .hover(|s| s.bg(rgb(palette.hover)))
            .child(div().flex_none().w(px(NUMBER)).semibold().child(title))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(version.said.to_string()))
                    .child(
                        div()
                            .small()
                            .text_color(rgb(palette.muted))
                            .child(units::ago(now, seconds(version.at))),
                    ),
            )
            .child(if newest {
                div()
                    .small()
                    .medium()
                    .text_color(rgb(palette.ok))
                    .child("In use")
                    .into_any_element()
            } else {
                use_it().into_any_element()
            })
            .on_click(cx.listener(move |view, _, _, cx| {
                if let Some(open) = &mut view.open {
                    open.beside = Some(number);
                }
                cx.notify();
            }))
            .into_any_element()
    }
}

fn card(palette: &Palette) -> Div {
    div()
        .rounded(px(RADIUS_LARGE))
        .border_1()
        .border_color(rgb(palette.line))
        .overflow_hidden()
}

/// The version picked beside today's, the lines that differ marked; today's
/// alone where it is the one picked.
fn sides(open: &Open, beside: u32, dialect: Dialect, palette: &Palette) -> Div {
    let both = div().flex().gap(px(S3));
    let Some(now) = open.versions.first() else {
        return both;
    };
    let today = |marked: &[bool]| {
        side(
            "Now".to_owned(),
            &now.asks.sql,
            (marked, palette.added),
            dialect,
            palette,
        )
    };
    let picked = open.versions.iter().skip(1).find(|v| v.number == beside);
    let Some(picked) = picked else {
        return both.child(today(&[]));
    };
    let (gone, new) = changed_lines(&picked.asks.sql, &now.asks.sql);
    both.child(side(
        format!("Version {}", picked.number),
        &picked.asks.sql,
        (&gone, palette.removed),
        dialect,
        palette,
    ))
    .child(today(&new))
}

/// Which lines of each are not in the other, in order.
pub(in crate::shell) fn changed_lines(before: &str, after: &str) -> (Vec<bool>, Vec<bool>) {
    let mut sides = (Vec::new(), Vec::new());
    for line in diff(before, after).lines {
        match line {
            Line::Same(_) => {
                sides.0.push(false);
                sides.1.push(false);
            }
            Line::Removed(..) => sides.0.push(true),
            Line::Added(..) => sides.1.push(true),
        }
    }
    sides
}

fn side(
    title: String,
    sql: &str,
    (marked, ground): (&[bool], u32),
    dialect: Dialect,
    palette: &Palette,
) -> Across {
    let lines = sql_text::lines(sql, dialect, LINES, palette);
    across(
        SharedString::from(format!("sql-{title}")),
        card(palette)
            .flex_1()
            .min_w_0()
            .min_h(px(SIDE_LEAST))
            .py(px(S3))
            .child(div().px(px(S4)).pb(px(S3)).semibold().child(title))
            .children(lines.into_iter().enumerate().map(|(at, line)| {
                let changed = marked.get(at).copied().unwrap_or(false);
                line.px(px(S4)).when(changed, |d| d.bg(rgb(ground)))
            })),
    )
}

#[cfg(test)]
mod tests {
    use super::changed_lines;

    #[test]
    fn only_the_lines_that_differ_are_marked() {
        let before = "SELECT 1\nWHERE a\nGROUP BY 1";
        let after = "SELECT 1\nWHERE b\n  AND c\nGROUP BY 1";
        assert_eq!(
            changed_lines(before, after),
            (vec![false, true, false], vec![false, true, true, false])
        );
    }
}
