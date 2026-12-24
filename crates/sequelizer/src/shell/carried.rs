//! SQL carried to another environment's window: the boards' M3.
//!
//! ⌃⌘↓ and ⌃⌘↑ (or the toolbar's "Same query on") open the next or the
//! previous environment of this database, in pipeline order, in its own
//! window, with the tab's SQL in a new tab there, unrun. That tab says
//! where it came from. On a protected environment its first run waits for
//! the database's name, typed where its results will be: SQL written
//! against staging is never run on production by habit.

use std::ops::Range;

use gpui::{
    AppContext as _, Context, Div, Entity, Focusable as _, InteractiveElement as _,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    prelude::FluentBuilder as _, px, rgb,
};

use super::{QueryTab, Shell};
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::theme::Palette;
use crate::theme::size::{ICON, RADIUS, S1, S2, S3};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, dot, icon, keys_chip};

/// Where a tab's SQL came from, and what its first run waits for.
pub(super) struct Arrived {
    /// The environment whose window it came from: "staging".
    pub(super) from: Box<str>,
    /// On a protected environment, until the database's name is typed.
    guard: Option<Guard>,
}

impl Arrived {
    /// The environment it came from, while its first run here still waits
    /// for the database's name.
    pub(super) fn waits_for_name(&self) -> Option<&str> {
        self.guard.as_ref().map(|_| &*self.from)
    }
}

/// The first run of carried SQL on a protected environment, waiting.
struct Guard {
    field: Entity<TextField>,
    /// The statements a run asked for, run once the name is typed.
    held: Option<Vec<Range<usize>>>,
    _events: Subscription,
}

impl Shell {
    /// ⌃⌘↓ (`later`) or ⌃⌘↑: the next or previous environment's window,
    /// with this tab's SQL.
    pub(super) fn step_environment(&mut self, later: bool, cx: &mut Context<Self>) {
        let Some(here) = self.saved.as_ref().map(|s| s.id) else {
            return;
        };
        let siblings = &self.switcher.siblings;
        let Some(at) = siblings.iter().position(|s| s.id == here) else {
            return;
        };
        let next = if later {
            at.checked_add(1)
        } else {
            at.checked_sub(1)
        };
        if let Some(id) = next.and_then(|i| siblings.get(i)).map(|s| s.id) {
            self.switch_to(id, cx);
        }
    }

    /// `sql`, carried from `from`'s window, in a new tab here, unrun.
    pub fn carry_in(
        &mut self,
        sql: &str,
        from: Box<str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_tab(sql, window, cx);
        let guard = self.protected().then(|| self.guard(window, cx));
        if let Some(tab) = self.tabs.last_mut() {
            tab.arrived = Some(Arrived { from, guard });
        }
        // On a protected environment the name is what's asked for first.
        self.focus_guard(window, cx);
        cx.notify();
    }

    fn guard(&self, window: &Window, cx: &mut Context<Self>) -> Guard {
        let appearance = self.appearance;
        let database = self
            .link
            .connection()
            .map_or_else(String::new, |c| c.database().to_owned());
        let field = cx.new(|cx| {
            TextField::new("", cx)
                .mono()
                .with_placeholder(database)
                .with_appearance(appearance)
        });
        let number = self.next_tab.saturating_sub(1);
        let events = cx.subscribe_in(&field, window, move |shell, _, event, _, cx| match event {
            FieldEvent::Submit => shell.run_carried(number, cx),
            FieldEvent::Changed => cx.notify(),
        });
        Guard {
            field,
            held: None,
            _events: events,
        }
    }

    /// A run asked for in tab `number`: held, if carried SQL there still
    /// waits for the database's name. Says whether it was held.
    pub(super) fn hold_carried(
        &mut self,
        index: usize,
        ranges: &[Range<usize>],
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(guard) = self
            .tabs
            .get_mut(index)
            .and_then(|tab| tab.arrived.as_mut())
            .and_then(|arrived| arrived.guard.as_mut())
        else {
            return false;
        };
        guard.held = Some(ranges.to_vec());
        cx.notify();
        true
    }

    /// Whether the name typed in `tab`'s guard is the database's.
    fn named(&self, guard: &Guard, cx: &gpui::App) -> bool {
        self.link
            .connection()
            .is_some_and(|c| guard.field.read(cx).text().trim() == c.database())
    }

    /// The name is typed: the guard goes, and what was held (or the
    /// statement under the cursor) runs.
    fn run_carried(&mut self, number: u32, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(number) else {
            return;
        };
        let typed = self
            .tabs
            .get(index)
            .and_then(|tab| tab.arrived.as_ref())
            .and_then(|arrived| arrived.guard.as_ref())
            .is_some_and(|guard| self.named(guard, cx));
        if !typed {
            return;
        }
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        let held = tab
            .arrived
            .as_mut()
            .and_then(|arrived| arrived.guard.take())
            .and_then(|guard| guard.held);
        // Entity handles are cheap references.
        let editor = tab.editor.clone();
        match held {
            Some(ranges) => self.run(number, &editor, &ranges, cx),
            None => editor.update(cx, |editor, cx| editor.run_statement(cx)),
        }
        cx.notify();
    }

    /// `SEQUELIZER_DEV_CARRIED=<name>`: types that name into the shown
    /// tab's guard and presses Run, once connected. For development, never
    /// in normal use.
    pub(super) fn dev_carried(&mut self, cx: &mut Context<Self>) {
        let Ok(name) = std::env::var("SEQUELIZER_DEV_CARRIED") else {
            return;
        };
        let Some((number, field)) = self.active_tab().and_then(|tab| {
            let guard = tab.arrived.as_ref()?.guard.as_ref()?;
            // Entity handles are cheap references.
            Some((tab.number, guard.field.clone()))
        }) else {
            return;
        };
        field.update(cx, |field, cx| field.set_text(&name, cx));
        self.run_carried(number, cx);
    }

    /// Where carried SQL's results will be, while its first run waits:
    /// not run here, where it came from, and the name to type.
    pub(super) fn carried_card(
        &self,
        tab: &QueryTab,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let arrived = tab.arrived.as_ref()?;
        let guard = arrived.guard.as_ref()?;
        let environment = self
            .environment()
            .map_or_else(|| "this environment".to_owned(), |e| e.name.to_string());
        let database = self.link.connection().map(|c| c.database().to_owned())?;
        let ready = self.named(guard, cx);
        let number = tab.number;
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(S2))
                .bg(rgb(palette.work))
                .text_color(rgb(palette.work_text))
                .child(icon(Icon::Play, ICON, palette.muted))
                .child(div().title().child(format!("Not run on {environment}")))
                .child(div().body().text_color(rgb(palette.muted)).child(format!(
                    "This SQL came from {}'s window, which keeps its tab and results.",
                    arrived.from
                )))
                .child(
                    div()
                        .body()
                        .text_color(rgb(palette.muted))
                        .child(format!("Type {database} to run it here.")),
                )
                .child(
                    div()
                        .mt(px(S1))
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .child(div().w(px(220.)).child(guard.field.clone()))
                        .child(
                            Button::new("run-carried", format!("Run on {environment}"))
                                .kind(Kind::Primary)
                                .disabled(!ready)
                                .render(palette)
                                .on_click(cx.listener(move |shell, _, _, cx| {
                                    shell.run_carried(number, cx);
                                })),
                        ),
                )
                .when(guard.held.is_some(), |d| {
                    d.child(
                        div()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child("What you ran waits here until the name is typed."),
                    )
                }),
        )
    }

    /// Focuses the guard's field of the tab shown, if it has one.
    pub(super) fn focus_guard(&self, window: &mut Window, cx: &mut gpui::App) {
        if let Some(guard) = self
            .active_tab()
            .and_then(|tab| tab.arrived.as_ref())
            .and_then(|arrived| arrived.guard.as_ref())
        {
            guard.field.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    /// The toolbar's "Same query on": this database's environments, the
    /// one here marked, each pressed to carry the tab's SQL there.
    pub(super) fn same_query_on(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let siblings = &self.switcher.siblings;
        if siblings.len() < 2 {
            return None;
        }
        let here = self.saved.as_ref().map(|s| s.id);
        let pills = siblings.iter().map(|member| {
            let id = member.id;
            let on = Some(id) == here;
            let color = palette.hue(member.environment.hue);
            let name = if member.replica {
                format!("{} replica", member.environment.name)
            } else {
                member.environment.name.to_string()
            };
            div()
                .id(("same-query-on", u64::try_from(id).unwrap_or_default()))
                .h(px(22.))
                .px(px(S2))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(px(RADIUS))
                .border_1()
                .caption()
                .when(on, |d| {
                    d.border_color(rgb(color)).text_color(rgb(color)).semibold()
                })
                .when(!on, |d| {
                    d.border_color(rgb(palette.border))
                        .text_color(rgb(palette.muted))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(palette.hover_side)))
                        .on_click(cx.listener(move |shell, _, _, cx| shell.switch_to(id, cx)))
                })
                .child(dot(color, 6.))
                .child(name)
        });
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(S1))
                .child(
                    div()
                        .mr(px(S1))
                        .caption()
                        .text_color(rgb(palette.muted))
                        .child("Same query on"),
                )
                .children(pills)
                .child(div().ml(px(S1)).child(keys_chip("⌃⌘↑", palette, false)))
                .child(keys_chip("⌃⌘↓", palette, false))
                .pr(px(S3)),
        )
    }
}
