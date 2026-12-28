//! While no model answers: one line that says so, and the way to
//! Settings, the only place where AI is set up.

use gpui::{Div, Stateful, prelude::*};

use crate::settings::Page;
use crate::theme::Palette;
use crate::ui::{Button, Kind};

/// Nobody answers here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::shell) struct Unset {
    /// The provider chosen, where only its key is missing.
    keyless: Option<&'static str>,
}

impl Unset {
    pub(in crate::shell) const fn new(keyless: Option<&'static str>) -> Self {
        Self { keyless }
    }

    /// What is missing, in a line.
    pub(in crate::shell) fn said(self) -> String {
        self.keyless.map_or_else(
            || "AI isn't set up yet.".to_owned(),
            |vendor| {
                let name = sequelizer_ai::display_name(vendor);
                format!("AI needs your {name} key.")
            },
        )
    }

    /// Where it is put right.
    pub(in crate::shell) const fn page(self) -> Page {
        match self.keyless {
            Some(vendor) => Page::Provider(vendor),
            // Straight to who could: from there, one press or a key.
            None => Page::Add(None),
        }
    }

    /// "Set up AI": Settings, there.
    pub(in crate::shell) fn button(self, kind: Kind, palette: &Palette) -> Stateful<Div> {
        Button::new("ai-set-up", "Set up AI")
            .kind(kind)
            .render(palette)
            .debug_selector(|| "ai-set-up".to_owned())
            .on_click(move |_, _, cx| crate::windows::show_settings(self.page(), cx))
    }
}
