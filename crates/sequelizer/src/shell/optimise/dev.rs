//! `SEQUELIZER_DEV_OPTIMISE=<step>;<step>…` walks Optimise for
//! screenshots, a step each time nothing is under way. For development,
//! never in normal use. The steps: `finding:<nth, from 1>`, `do`, `done`,
//! `aside`, `check`, `check:<sql>`, `try`, `sql`, `set-aside:<why>` (which
//! writes the store), `write` (it calls the answers model),
//! `compare:<sql>` and `say:<n>=<value>,…`, what its parameters stand for.

use gpui::{Context, Window};
use sequelizer_engine::optimise::Finding;

use super::{Optimise, Page};

pub(super) fn steps() -> Vec<String> {
    let Ok(steps) = crate::switches::var("SEQUELIZER_DEV_OPTIMISE") else {
        return Vec::new();
    };
    steps.split(';').rev().map(str::to_owned).collect()
}

impl Optimise {
    /// Takes the next step, once what came before it is done.
    pub(super) fn dev_step(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.dev.is_empty() || !self.idle(cx) {
            return;
        }
        if let Some(step) = self.dev.pop() {
            cx.defer_in(window, move |view, window, cx| {
                let (what, of) = step.split_once(':').unwrap_or((&step, ""));
                view.dev_take(what, of, window, cx);
                cx.notify();
            });
        }
    }

    pub(in crate::shell) fn dev_take(
        &mut self,
        what: &str,
        of: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = match &self.page {
            Page::Finding(key) => key.clone(), // the step's own
            _ => String::new(),
        };
        match what {
            "finding" => {
                let at = of.parse::<usize>().unwrap_or(1).saturating_sub(1);
                let nth = self.to_do().nth(at).map(Finding::key);
                if let Some(key) = nth {
                    self.show(Page::Finding(key), cx);
                }
            }
            "do" => self.show(Page::ToDo, cx),
            "done" => self.show(Page::Done, cx),
            "aside" => self.show(Page::Aside, cx),
            "check" => {
                self.show(Page::Check, cx);
                if !of.is_empty() {
                    self.check.update(cx, |check, cx| check.paste(of, cx));
                }
            }
            "try" => self.try_it(&key, cx),
            "sql" => self.open_sql(&key, cx),
            "set-aside" => {
                self.ask_why(key, window, cx);
                if let Some(asking) = &self.setting_aside {
                    asking.field.update(cx, |field, cx| field.set_text(of, cx));
                }
                self.put_aside(cx);
            }
            "say" => self.say(of, cx),
            "write" => self.write_it(&key, cx),
            "compare" => self.compare_with(&key, of, false, cx),
            _ => {}
        }
    }
}
