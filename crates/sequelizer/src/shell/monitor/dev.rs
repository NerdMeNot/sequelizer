//! `SEQUELIZER_DEV_MONITOR=<step>;<step>…` walks Monitor for screenshots,
//! a step once the server is read. For development, never in normal use.
//! The steps: `now`, `sessions`, `sessions:<running|waiting|idle>`,
//! `replicas`, `pick` (whoever others wait on), `end` (its SQL, in Query),
//! `limits`.

use gpui::{Context, Window};
use sequelizer_engine::monitor::Which;

use super::{Monitor, Page};

pub(super) fn steps() -> Vec<String> {
    let Ok(steps) = crate::switches::var("SEQUELIZER_DEV_MONITOR") else {
        return Vec::new();
    };
    steps.split(';').rev().map(str::to_owned).collect()
}

impl Monitor {
    /// Takes the next step, once the server was read.
    pub(super) fn dev_step(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.dev.is_empty() || self.now.is_none() {
            return;
        }
        if let Some(step) = self.dev.pop() {
            cx.defer_in(window, move |view, _, cx| {
                let (what, of) = step.split_once(':').unwrap_or((&step, ""));
                view.dev_take(what, of, cx);
            });
        }
    }

    pub(in crate::shell) fn dev_take(&mut self, what: &str, of: &str, cx: &mut Context<Self>) {
        let head = self.held_by;
        match what {
            "now" => self.show(Page::Now, cx),
            "sessions" => {
                self.which = match of {
                    "running" => Which::Running,
                    "waiting" => Which::Waiting,
                    "idle" => Which::Idle,
                    _ => Which::All,
                };
                self.show(Page::Sessions, cx);
            }
            "replicas" => self.show(Page::Replicas, cx),
            "pick" => self.picked = head,
            "end" => {
                if let Some(pid) = head {
                    self.end(pid, cx);
                }
            }
            "limits" => self.explaining = true,
            _ => {}
        }
        cx.notify();
    }
}
