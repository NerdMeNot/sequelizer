//! Editing one statement in the SQL editor with the model's help: say
//! what to change, read the change as a diff, apply it or not. Nothing
//! runs; the model sees the statement and the catalog, never rows.
//!
//! It floats over the editor's foot, so nothing moves when it opens.

use std::ops::Range;
use std::sync::Arc;

use gpui::{
    AppContext as _, AsyncApp, Context, Div, Entity, EventEmitter, FocusHandle, Focusable as _,
    KeyDownEvent, Subscription, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_ai::{Conversation, Spend, Tool, Trouble};
use sequelizer_context::{Brief, Budget, Catalog, Name, Part};
use sequelizer_editor::diff::{self, Change};
use sequelizer_engine::Environment;

use super::{MAX_STEPS, Place, Rules, look_up, read_rules, record_spend, trouble};
use crate::ai::{self, Key};
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::io::Io;
use crate::settings::Page;
use crate::theme::size::{ICON_SMALL, RADIUS, S1, S2, S3};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, carved, icon, popover_shadow};
use crate::windows;

/// The most lines of the diff shown before it scrolls.
const DIFF_HEIGHT: f32 = 220.;

pub enum EditEvent {
    /// Put `after` in place of `range`, if it still holds `before`.
    Apply {
        range: Range<usize>,
        before: Box<str>,
        after: Box<str>,
    },
    Close,
}

/// One line of the proposed change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Same,
    Removed,
    Added,
}

enum Stage {
    /// Waiting for what to change.
    Asking,
    Working,
    Ready {
        /// What it was asked, so ↵ on the same words applies.
        asked: Box<str>,
        after: Box<str>,
        lines: Vec<(Mark, Box<str>)>,
        note: Box<str>,
        spend: Spend,
        model: Box<str>,
    },
    Failed {
        trouble: Trouble,
        settings: bool,
    },
}

pub struct InlineEdit {
    appearance: Appearance,
    field: Entity<TextField>,
    /// The statement's place in the editor, and its text when asked.
    range: Range<usize>,
    before: Box<str>,
    place: Place,
    catalog: Arc<Catalog>,
    stage: Stage,
    task: Option<Task<()>>,
    apply_when_ready: bool,
    _events: Subscription,
}

impl EventEmitter<EditEvent> for InlineEdit {}

impl InlineEdit {
    pub fn new(
        appearance: Appearance,
        place: Place,
        catalog: Arc<Catalog>,
        range: Range<usize>,
        before: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = cx.new(|cx| {
            let mut field = TextField::new("", cx)
                .with_placeholder("Change this statement: “only the last 90 days”…");
            field.set_appearance(appearance, cx);
            field
        });
        let events = cx.subscribe_in(&field, window, |edit, _, event: &FieldEvent, _, cx| {
            if matches!(event, FieldEvent::Submit) {
                edit.submit(cx);
            }
        });
        Self {
            appearance,
            field,
            range,
            before: before.into(),
            place,
            catalog,
            stage: Stage::Asking,
            task: None,
            apply_when_ready: false,
            _events: events,
        }
    }

    pub fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.field.read(cx).focus_handle(cx)
    }

    /// Asks for `instruction`, as if typed and ↵ pressed; with `apply`,
    /// applies what comes back, as ↵ again would. For development runs.
    pub fn ask(&mut self, instruction: &str, apply: bool, cx: &mut Context<Self>) {
        self.field
            .update(cx, |field, cx| field.set_text(instruction, cx));
        self.apply_when_ready = apply;
        self.start(instruction.into(), cx);
    }

    /// ↵: asks, or applies what came back for the same words.
    fn submit(&mut self, cx: &mut Context<Self>) {
        let instruction: Box<str> = self.field.read(cx).text().trim().into();
        if instruction.is_empty() || matches!(self.stage, Stage::Working) {
            return;
        }
        if let Stage::Ready { asked, .. } = &self.stage
            && *asked == instruction
        {
            self.apply(cx);
            return;
        }
        self.start(instruction, cx);
    }

    fn apply(&self, cx: &mut Context<Self>) {
        if let Stage::Ready { after, .. } = &self.stage {
            cx.emit(EditEvent::Apply {
                range: self.range.clone(),
                // The editor checks the statement is still this.
                before: self.before.clone(),
                after: after.clone(),
            });
        }
    }

    fn start(&mut self, instruction: Box<str>, cx: &mut Context<Self>) {
        self.stage = Stage::Working;
        let rules = read_rules(&self.place, cx);
        let job = Job {
            place: self.place.clone(),
            catalog: Arc::clone(&self.catalog),
            before: self.before.clone(),
            instruction,
        };
        self.task = Some(cx.spawn(async move |this, cx| {
            let stage = rewrite(job, rules.await, cx).await;
            this.update(cx, |edit, cx| {
                edit.stage = stage;
                edit.task = None;
                if edit.apply_when_ready {
                    edit.apply(cx);
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }
}

/// What one rewrite needs, owned by its task.
struct Job {
    place: Place,
    catalog: Arc<Catalog>,
    before: Box<str>,
    instruction: Box<str>,
}

fn refusal(said: &str, fix: &str, settings: bool) -> (Trouble, bool) {
    (trouble(said, fix), settings)
}

fn failed(said: &str, fix: &str, settings: bool) -> Stage {
    Stage::Failed {
        trouble: trouble(said, fix),
        settings,
    }
}

/// What a rewrite is sent with, once the rules allow it.
struct Setup {
    model: Box<str>,
    vendor: &'static str,
    tools: Arc<[Tool]>,
    preamble: Arc<str>,
    rules: Rules,
}

/// Checks the rules allow a rewrite here, and builds what it is sent with.
/// An `Err` is why not, and whether Settings can put it right.
fn setup(job: &Job, rules: Option<Rules>) -> Result<Setup, (Trouble, bool)> {
    let Some(rules) = rules else {
        return Err(refusal("Sequelizer's own file couldn't be read", "", false));
    };
    let Some(model) = rules.model.clone() else {
        return Err(refusal(
            "No model answers questions yet",
            "Set up a provider and pick a model for answers in Settings › AI.",
            true,
        ));
    };
    if let Some(limit) = rules.over_limit {
        return Err(refusal(
            &format!("This month's limit of ${limit:.2} is reached"),
            "Raise or remove the limit in Settings › AI to ask more this month.",
            true,
        ));
    }
    if !rules.privacy.query_text {
        return Err(refusal(
            "This connection never sends query text to the AI",
            "The statement is what it would edit. Allow query text in Settings › AI privacy.",
            true,
        ));
    }
    let Some(vendor) = ai::vendor_of(&model) else {
        return Err(refusal(
            "Unknown provider",
            "Pick another model in Settings › AI.",
            true,
        ));
    };
    let tools = sequelizer_context::tools(false)
        .iter()
        .map(|spec| Tool::new(spec.name, spec.description, spec.arguments))
        .collect::<Result<Arc<[Tool]>, _>>()
        .map_err(|error| refusal(&error.to_string(), "", false))?;
    let memory: Vec<(&Name, &str)> = rules
        .memory
        .iter()
        .map(|note| (&note.table, &*note.note))
        .collect();
    let brief = Brief {
        engine: &job.place.engine,
        database: &job.place.database,
        environment: job.place.environment.map(Environment::display_name),
        reads: None,
        looking_at: &[],
        memory: &memory,
        drafts_writes: false,
        admin: false,
    };
    let preamble = brief
        .edit_preamble(
            &job.catalog,
            &job.before,
            &job.instruction,
            Budget::default(),
        )
        .into();
    Ok(Setup {
        model,
        vendor,
        tools,
        preamble,
        rules,
    })
}

/// Asks the model for the rewritten statement, letting it look tables up.
async fn rewrite(job: Job, rules: Option<Rules>, cx: &AsyncApp) -> Stage {
    let Setup {
        model,
        vendor,
        tools,
        preamble,
        rules,
    } = match setup(&job, rules) {
        Ok(setup) => setup,
        Err((trouble, settings)) => return Stage::Failed { trouble, settings },
    };
    let connecting = cx.update(|cx| {
        ai::connect(
            cx.global::<Io>(),
            &model,
            Key::from_kept(rules.key),
            rules.address.clone(),
        )
    });
    let gateway = match connecting.await {
        Ok(gateway) => gateway,
        Err(trouble) => {
            return Stage::Failed {
                trouble,
                settings: true,
            };
        }
    };
    let mut conversation = Conversation::new();
    conversation.ask(&job.instruction);
    let mut spend = Spend::default();
    let mut text = None;
    for _ in 0..MAX_STEPS {
        let stepping = cx.update(|cx| {
            ai::step(
                cx.global::<Io>(),
                &gateway,
                vendor,
                conversation,
                Arc::clone(&preamble),
                Arc::clone(&tools),
            )
        });
        let (back, stepped) = stepping.await;
        let stepped = match stepped {
            Ok(stepped) => stepped,
            Err(trouble) => {
                record_spend(model, spend, cx).await;
                return Stage::Failed {
                    trouble,
                    settings: false,
                };
            }
        };
        spend = spend.plus(stepped.spend);
        let Some(back) = back else {
            break;
        };
        conversation = back;
        if stepped.calls.is_empty() {
            text = Some(stepped.text);
            break;
        }
        let answers: Vec<_> = stepped
            .calls
            .into_iter()
            .map(|call| {
                let outcome = look_up(&job.catalog, &call).map_or_else(
                    || Err("Only find_tables and describe_table are here.".to_owned()),
                    |(_, outcome)| outcome,
                );
                (call, outcome)
            })
            .collect();
        conversation.answer(answers);
    }
    record_spend(model.clone(), spend, cx).await;
    let Some(text) = text else {
        return failed(
            &format!("No answer after {MAX_STEPS} steps"),
            "Ask again, more narrowly.",
            false,
        );
    };
    proposed(&job, &text, spend, model)
}

/// The model's reply as a change: its SQL block, and its words.
fn proposed(job: &Job, text: &str, spend: Spend, model: Box<str>) -> Stage {
    let parts = sequelizer_context::parts(text);
    let sql = parts.iter().find_map(|part| match part {
        Part::Sql(sql) => Some(*sql),
        Part::Text(_) | Part::Go(_) => None,
    });
    let note = parts
        .iter()
        .filter_map(|part| match part {
            Part::Text(words) => Some(words.trim()),
            Part::Sql(_) | Part::Go(_) => None,
        })
        .filter(|words| !words.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let Some(sql) = sql else {
        return failed(
            if note.is_empty() {
                "No SQL came back"
            } else {
                &note
            },
            "",
            false,
        );
    };
    let after = keep_trailing(&job.before, sql);
    let lines = diff::lines(&job.before, &after)
        .into_iter()
        .map(|change| match change {
            Change::Same(line) => (Mark::Same, line.into()),
            Change::Removed(line) => (Mark::Removed, line.into()),
            Change::Added(line) => (Mark::Added, line.into()),
        })
        .collect();
    Stage::Ready {
        asked: job.instruction.clone(),
        after: after.into(),
        lines,
        note: note.into(),
        spend,
        model,
    }
}

/// `after`, ending as `before` did: the white space after the statement
/// is the editor's, not the model's, and so is the semicolon: a statement
/// taken without one is usually followed by one in the editor.
fn keep_trailing(before: &str, after: &str) -> String {
    let kept = before.trim_end();
    let tail = before.get(kept.len()..).unwrap_or_default();
    let after = after.trim_end();
    let after = if kept.ends_with(';') {
        after
    } else {
        after.trim_end_matches(';').trim_end()
    };
    format!("{after}{tail}")
}

impl Render for InlineEdit {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        div()
            .absolute()
            .left(px(S3))
            .right(px(S3))
            .bottom(px(S3))
            .p(px(S2))
            .flex()
            .flex_col()
            .gap(px(S2))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text))
            .shadow(popover_shadow(palette))
            .body()
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(EditEvent::Close);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(carved(Icon::Sparkle, ICON_SMALL, palette.accent, palette))
                    .child(div().flex_1().min_w_0().child(self.field.clone()))
                    .child(
                        div()
                            .flex_none()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child(match self.stage {
                                Stage::Ready { .. } => "↵ apply · esc",
                                _ => "↵ ask · esc",
                            }),
                    ),
            )
            .child(self.body(palette, cx))
    }
}

impl InlineEdit {
    fn body(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let quiet = div().caption().text_color(rgb(palette.muted));
        match &self.stage {
            Stage::Asking => quiet.child(
                "Edits only this statement, in the editor. Nothing runs. Sent: the statement and the catalog.",
            ),
            Stage::Working => quiet.child("Rewriting…"),
            Stage::Failed { trouble, settings } => div()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(icon(Icon::Alert, ICON_SMALL, palette.danger))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .small()
                        .child(if trouble.fix.is_empty() {
                            trouble.said.to_string()
                        } else {
                            format!("{}. {}", trouble.said, trouble.fix)
                        }),
                )
                .when(*settings, |d| {
                    d.child(
                        Button::new("edit-settings", "Open Settings › AI")
                            .small()
                            .render(palette)
                            .on_click(|_, _, cx| {
                                cx.defer(|cx| windows::show_settings(Page::Overview, cx).detach());
                            }),
                    )
                }),
            Stage::Ready {
                lines,
                note,
                spend,
                model,
                ..
            } => div()
                .flex()
                .flex_col()
                .gap(px(S2))
                .child(
                    div()
                        .id("edit-diff")
                        .max_h(px(DIFF_HEIGHT))
                        .overflow_y_scroll()
                        .rounded(px(RADIUS))
                        .border_1()
                        .border_color(rgb(palette.border))
                        .py(px(S1))
                        .children(lines.iter().map(|(mark, line)| diff_line(*mark, line, palette))),
                )
                .when(!note.is_empty(), |d| d.child(div().small().child(note.to_string())))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .child(quiet.flex_1().min_w_0().truncate().child(source(spend, model)))
                        .child(
                            Button::new("edit-discard", "Discard")
                                .kind(Kind::Quiet)
                                .small()
                                .render(palette)
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(EditEvent::Close))),
                        )
                        .child(
                            Button::new("edit-apply", "Apply")
                                .kind(Kind::Primary)
                                .keys("↵")
                                .small()
                                .render(palette)
                                .on_click(cx.listener(|edit, _, _, cx| edit.apply(cx))),
                        ),
                ),
        }
    }
}

fn diff_line(mark: Mark, line: &str, palette: &Palette) -> Div {
    let (sign, ink, ground) = match mark {
        Mark::Same => (" ", palette.muted, None),
        Mark::Removed => ("−", palette.danger, Some(palette.removed)),
        Mark::Added => ("+", palette.ok, Some(palette.pending)),
    };
    div()
        .px(px(S2))
        .flex()
        .gap(px(S2))
        .small()
        .mono()
        .when_some(ground, |d, ground| d.bg(rgb(ground)))
        .child(div().flex_none().text_color(rgb(ink)).child(sign))
        .child(
            div()
                .min_w_0()
                .when(mark == Mark::Same, |d| d.text_color(rgb(palette.muted)))
                // Drawn text owns its string.
                .child(line.to_owned()),
        )
}

/// Where the change came from and what it cost.
fn source(spend: &Spend, model: &str) -> String {
    let model = model.split_once('/').map_or(model, |(_, name)| name);
    let tokens = spend
        .input_tokens
        .unwrap_or(0)
        .saturating_add(spend.output_tokens.unwrap_or(0));
    let cost = spend
        .cost_usd
        .map_or_else(String::new, |cost| format!(" · ${cost:.3}"));
    format!(
        "Edits only this statement; nothing runs. From the catalog · {model} · {} tokens{cost}",
        crate::units::compact(tokens)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_editors_trailing_space_is_kept() {
        assert_eq!(
            keep_trailing("select 1;\n\n", "SELECT 1;\n"),
            "SELECT 1;\n\n"
        );
        assert_eq!(keep_trailing("select 1", "SELECT 2\n"), "SELECT 2");
        // The editor's semicolon follows the range: none added before it.
        assert_eq!(keep_trailing("select 1", "SELECT 2;\n"), "SELECT 2");
        assert_eq!(keep_trailing("select 1;", "SELECT 2;"), "SELECT 2;");
    }
}
