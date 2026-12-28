//! `SEQUELIZER_DEV_LAKE=<step>;<step>…` walks Lake for screenshots, a step
//! once the page before it is read. For development, never in normal use.
//! The steps: `changes`, `upkeep`, `catalog`, `open:<n>` (the nth change, from 1).

use gpui::{Context, Window};

use super::{LakePages, Page};

pub(super) fn steps() -> Vec<String> {
    let Ok(steps) = crate::switches::var("SEQUELIZER_DEV_LAKE") else {
        return Vec::new();
    };
    steps.split(';').rev().map(str::to_owned).collect()
}

impl LakePages {
    pub(super) fn dev_step(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.dev.is_empty() || !self.connected || !self.is_read(cx) {
            return;
        }
        if let Some(step) = self.dev.pop() {
            cx.defer_in(window, move |view, _, cx| {
                let (what, of) = step.split_once(':').unwrap_or((&step, ""));
                match what {
                    "changes" => view.show(Page::Changes, cx),
                    "upkeep" => view.show(Page::Upkeep, cx),
                    "catalog" => view.show(Page::Catalog, cx),
                    "open" => {
                        let nth = of.parse::<usize>().unwrap_or(1).saturating_sub(1);
                        view.changes.update(cx, |view, cx| view.open_nth(nth, cx));
                    }
                    _ => {}
                }
                cx.notify();
            });
        }
    }
}
