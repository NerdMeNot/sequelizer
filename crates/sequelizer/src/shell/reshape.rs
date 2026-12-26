//! The box an answer is changed in, in the person's words: "by airline,
//! as bars". One for a question's page and a dashboard's tile. The
//! plainest changes are made here with nobody asked; the rest are asked
//! of the model once ↵ is pressed. What the change is goes to whoever
//! opened the box; nothing is kept by it.

use gpui::{
    App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement,
    Render, SharedString, Styled, Subscription, Task, WeakEntity, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::chart::{Chart, Rows};
use sequelizer_sql::reshape::{Plain, Reshaped, plain};

use super::assistant::Assistant;
use super::assistant::narrow::Stopped;
use super::assistant::reshape::{Said, reshaped};
use super::assistant::view::shimmer;
use super::questions::sheet::{Sheet, stepped};
use crate::charts::Listed;
use crate::editor::Source;
use crate::field::{FieldEvent, TextField};
use crate::theme;
use crate::theme::Palette;
use crate::theme::size::{S1, S2};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, menu_panel};

/// As wide as a sentence.
const WIDE: f32 = 340.;

/// What came of the words.
pub(super) enum Reshape {
    /// The answer is to be changed so.
    To(Reshaped),
    /// They are a question for a conversation.
    Ask(String),
}

enum Stage {
    Typing,
    Working {
        _task: Task<()>,
    },
    Stopped(Stopped),
    /// What can't be done here, in the person's words.
    LeftOut(Vec<Box<str>>),
    /// The rows can't be drawn as this chart.
    Unsuited(Chart),
}

pub(super) struct ReshapeBox {
    field: Entity<TextField>,
    /// What is changed, and what it is called.
    name: Box<str>,
    sheet: Sheet,
    source: Source,
    /// The charts the rows shown can be drawn as.
    suits: Vec<Chart>,
    assistant: WeakEntity<Assistant>,
    stage: Stage,
    _events: Subscription,
}

impl EventEmitter<Reshape> for ReshapeBox {}

impl Focusable for ReshapeBox {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.read(cx).focus_handle(cx)
    }
}

impl ReshapeBox {
    pub(super) fn new(
        (name, sheet): (&str, Sheet),
        suits: Vec<Chart>,
        source: Source,
        assistant: WeakEntity<Assistant>,
        cx: &mut Context<Self>,
    ) -> Self {
        let field =
            cx.new(|cx| TextField::new("", cx).with_placeholder("By airline, as bars, only 2013"));
        let events = cx.subscribe(&field, |view, _, event: &FieldEvent, cx| match event {
            FieldEvent::Submit => view.submit(cx),
            // Other words: what was being asked is stopped.
            FieldEvent::Changed => {
                view.stage = Stage::Typing;
                cx.notify();
            }
        });
        Self {
            field,
            name: name.into(),
            sheet,
            source,
            suits,
            assistant,
            stage: Stage::Typing,
            _events: events,
        }
    }

    /// Types `words` and presses ↵, for screenshots.
    pub(super) fn dev_say(&self, words: &str, cx: &mut Context<Self>) {
        self.field.update(cx, |field, cx| field.set_text(words, cx));
        // Once the box has heard that its words changed.
        let view = cx.weak_entity();
        cx.defer(move |cx| {
            // Closed meanwhile, there is nothing to ask.
            view.update(cx, Self::submit).ok();
        });
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let words: Box<str> = self.field.read(cx).text().trim().into();
        if words.is_empty() || matches!(self.stage, Stage::Working { .. }) {
            return;
        }
        if let Some(change) = self.made_here(&words) {
            cx.emit(Reshape::To(change));
            return;
        }
        let said = Said {
            // The question's own copies: they outlive the box.
            name: self.name.clone(),
            sheet: self.sheet.clone(),
            suits: self.suits.clone(),
            source: self.source.clone(),
            words,
        };
        let assistant = self.assistant.clone();
        // Dropped, and so stopped, as the words change or the box closes.
        let task = cx.spawn(async move |view, cx| {
            let answered = reshaped(&assistant, &said, cx).await;
            view.update(cx, |view, cx| view.answered(answered, cx))
                // The box closed meanwhile.
                .ok();
        });
        self.stage = Stage::Working { _task: task };
        cx.notify();
    }

    /// A change that needs no model: a chart by its name, a stretch of
    /// time where the answer is over one.
    fn made_here(&self, words: &str) -> Option<Reshaped> {
        match plain(words)? {
            // Rows it can't draw have to be asked for another way.
            Plain::Chart(chart) => self.suits.contains(&chart).then(|| Reshaped {
                said: format!("As {}", chart.name().to_lowercase()).into(),
                chart: Some(chart),
                ..Reshaped::default()
            }),
            Plain::Step(step) => {
                let sql = stepped(self.source.dialect, &self.sheet.asks.sql, step)?;
                Some(Reshaped {
                    said: format!("By {}", step.word()).into(),
                    sql: Some(sql.into()),
                    ..Reshaped::default()
                })
            }
        }
    }

    fn answered(&mut self, answered: Result<Reshaped, Stopped>, cx: &mut Context<Self>) {
        match answered {
            Ok(change) => match (&change.sql, change.chart) {
                (None, None) => self.stage = Stage::LeftOut(change.left_out),
                (None, Some(chart)) if !self.suits.contains(&chart) => {
                    self.stage = Stage::Unsuited(chart);
                }
                _ => {
                    self.stage = Stage::Typing;
                    cx.emit(Reshape::To(change));
                }
            },
            Err(stopped) => self.stage = Stage::Stopped(stopped),
        }
        cx.notify();
    }

    fn below(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let list = div()
            .debug_selector(|| "reshape-said".to_owned())
            .px(px(S2))
            .py(px(S1))
            .flex()
            .flex_col()
            .items_start()
            .gap(px(S1))
            .small();
        let words = |said: String, ink: u32| div().text_color(rgb(ink)).child(said);
        // What is more than a change can be asked where more can be said.
        let converse = || {
            Button::new("reshape-converse", "Ask in Converse")
                .small()
                .render(palette)
                .debug_selector(|| "reshape-converse".to_owned())
                .on_click(cx.listener(|view, _, _, cx| {
                    let words = view.field.read(cx).text().trim().to_owned();
                    cx.emit(Reshape::Ask(words));
                }))
        };
        Some(match &self.stage {
            Stage::Typing => return None,
            Stage::Working { .. } => list.child(shimmer(
                "reshape-working",
                "Working out the change\u{2026}",
                palette,
            )),
            Stage::LeftOut(left) => list
                .child(words(
                    format!("This can\u{2019}t be done here: {}", left.join("; ")),
                    palette.warning,
                ))
                .child(converse()),
            Stage::Unsuited(chart) => list.child(words(
                format!(
                    "These rows can\u{2019}t be drawn as {}. {}.",
                    chart.name().to_lowercase(),
                    chart.needs()
                ),
                palette.warning,
            )),
            Stage::Stopped(Stopped::Unset(unset)) => list
                .child(words(unset.said(), palette.muted))
                .child(unset.button(Kind::Secondary, palette)),
            Stage::Stopped(Stopped::Trouble(trouble, page)) => list
                .child(words(trouble.said.to_string(), palette.warning))
                .when(!trouble.fix.is_empty(), |d| {
                    d.child(words(trouble.fix.to_string(), palette.muted))
                })
                .children(page.map(|page| {
                    Button::new("reshape-settings", "Open Settings")
                        .small()
                        .render(palette)
                        .on_click(move |_, _, cx| crate::windows::show_settings(page, cx))
                })),
        })
    }
}

impl Render for ReshapeBox {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        menu_panel(palette)
            .debug_selector(|| "reshape-box".to_owned())
            .occlude()
            .w(px(WIDE))
            .mt(px(S1))
            .child(Entity::clone(&self.field))
            .children(self.below(palette, cx))
    }
}

/// Puts `words` in the question box of the conversation just opened,
/// unsent.
pub(super) fn say_there(assistant: WeakEntity<Assistant>, words: &str, cx: &mut App) {
    let words = words.to_owned(); // they outlive the box
    // Once the window has opened it.
    cx.defer(move |cx| {
        assistant
            .update(cx, |assistant, cx| assistant.compose(&words, cx))
            // The window closed meanwhile.
            .ok();
    });
}

/// The charts `listed` can be drawn as.
pub(super) fn suits(listed: &Listed) -> Vec<Chart> {
    let rows = Rows::new(&listed.columns, &listed.rows);
    let all = Chart::ALL.into_iter();
    all.filter(|chart| rows.fits(*chart)).collect()
}

/// An answer changed in words, for now: what changed, and the sheet it
/// was before.
#[derive(Clone)]
pub(super) struct Changed {
    pub said: SharedString,
    /// What was asked and couldn't be done.
    pub left_out: Vec<Box<str>>,
    pub before: Sheet,
}

impl Changed {
    /// `sheet` changed as `change` says, and what there is to say of it;
    /// `earlier` is a change made to it before this one.
    pub(super) fn of(sheet: Sheet, change: Reshaped, earlier: Option<Self>) -> (Sheet, Self) {
        let mut next = match &change.sql {
            Some(sql) => sheet.asking(sql),
            None => sheet.clone(), // the one before is gone back to
        };
        if let Some(chart) = change.chart {
            next.look.chart = chart;
        }
        let said = if change.said.is_empty() {
            "Changed".to_owned()
        } else {
            change.said.to_string()
        };
        let (said, before) = match earlier {
            // Undo goes back to the question itself.
            Some(earlier) => (
                format!("{}, {}", earlier.said, lower(&said)),
                earlier.before,
            ),
            None => (said, sheet),
        };
        let changed = Self {
            said: said.into(),
            left_out: change.left_out,
            before,
        };
        (next, changed)
    }

    /// "By airline, as bars", with what couldn't be done.
    pub(super) fn line(&self) -> String {
        if self.left_out.is_empty() {
            return self.said.to_string();
        }
        format!("{}. Not done: {}", self.said, self.left_out.join("; "))
    }
}

/// `said` going on a sentence: its first letter small, unless it is a name
/// in capitals.
fn lower(said: &str) -> String {
    let mut letters = said.chars();
    match (letters.next(), letters.next()) {
        (Some(first), Some(second)) if !second.is_uppercase() => {
            let rest = said.get(first.len_utf8()..).unwrap_or_default();
            format!("{}{rest}", first.to_lowercase())
        }
        _ => said.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::chart::Look;
    use sequelizer_engine::question::Asks;

    use super::*;

    fn sheet(sql: &str) -> Sheet {
        let asks = Asks {
            sql: sql.into(),
            ..Asks::default()
        };
        Sheet::new(asks, Look::of(Chart::Columns))
    }

    #[test]
    fn a_change_on_a_change_goes_back_to_the_question() {
        let first = Reshaped {
            said: "By airline".into(),
            sql: Some("SELECT 2".into()),
            ..Reshaped::default()
        };
        let (now, changed) = Changed::of(sheet("SELECT 1"), first, None);
        assert_eq!(&*now.asks.sql, "SELECT 2");
        assert_eq!(now.look.chart, Chart::Columns);
        let second = Reshaped {
            said: "As bars".into(),
            chart: Some(Chart::Bars),
            left_out: vec!["in euros".into()],
            ..Reshaped::default()
        };
        let (now, changed) = Changed::of(now, second, Some(changed));
        assert_eq!((&*now.asks.sql, now.look.chart), ("SELECT 2", Chart::Bars));
        assert_eq!(changed.line(), "By airline, as bars. Not done: in euros");
        assert_eq!(changed.before, sheet("SELECT 1"));
    }

    #[test]
    fn a_name_in_capitals_stays_so() {
        assert_eq!(lower("Only 2013"), "only 2013");
        assert_eq!(lower("JFK alone"), "JFK alone");
        assert_eq!(lower(""), "");
    }
}
