//! Two models for one conversation, where the person turned that on in
//! Settings: the cheaper answers, and the stronger takes over where that
//! one isn't sure (`ask/flow/tier.rs`), or where the person presses Ask
//! Sonnet. It then stays for the rest of the conversation, as a question
//! that goes on from a hard one is as hard; picking who answers again
//! starts over.

use gpui::{
    Context, IntoElement, ParentElement, SharedString, Styled, WeakEntity, div, prelude::*, px, rgb,
};
use sequelizer_store::Tier;

use super::{Asked, Assistant, By, Rules, Turn};
use crate::ai::{Names, Tiered};
use crate::theme::Palette;
use crate::theme::size::{RADIUS, S2};
use crate::theme::ty::Type as _;
use crate::ui::tip;

impl Assistant {
    fn tiered(&self) -> Option<&Tiered> {
        self.rules.as_ref()?.tiered.as_ref()
    }

    /// The model the newest question goes to, and the one over it that
    /// takes over where it isn't sure.
    pub(super) fn answering_by(&self, rules: &Rules) -> Option<(Box<str>, Option<Box<str>>)> {
        // The answer's own copies, which outlive the rules.
        let model = rules.model.clone()?;
        let stronger = self
            .turns
            .last()
            .is_some_and(|turn| turn.by == By::Stronger);
        Some(match rules.tiered.as_ref().filter(|_| !stronger) {
            Some(Tiered { tier, first, .. }) => match tier {
                Tier::First => (first.clone(), Some(model)),
                Tier::Cheaper => (first.clone(), None),
                Tier::Stronger => (model, None),
            },
            None => (model, None),
        })
    }

    /// What the question box says of who answers: the two in turn, or the
    /// one it is now. `None` where there is only the one.
    pub(in crate::shell) fn who_answers(&self) -> Option<SharedString> {
        let Tiered { tier, names, .. } = self.tiered()?;
        // Names are shared strings: a clone is a cheap reference.
        Some(match tier {
            Tier::Stronger => names.then.clone(),
            _ if self.by == By::Stronger => names.then.clone(),
            Tier::First => both(names),
            Tier::Cheaper => names.first.clone(),
        })
    }

    /// Who answers was picked again: the conversation goes on with that.
    pub(super) const fn start_over(&mut self) {
        self.by = By::Usual;
    }

    /// "Ask Sonnet", where the cheaper model gave the newest answer.
    fn may_ask_stronger(&self, turn: &Turn) -> Option<SharedString> {
        let Tiered { first, names, .. } = self.tiered()?;
        let theirs = turn.model == *first
            && turn.by == By::Usual
            && turn.own.is_none()
            && turn.described.is_none();
        (theirs && self.may_retry()).then(|| format!("Ask {}", names.then).into())
    }

    /// Asks the newest question of the stronger model: another version of
    /// its answer, the cheaper one's kept beside it.
    pub(super) fn ask_stronger(&mut self, cx: &mut Context<Self>) {
        if self.may_retry() {
            self.by = By::Stronger;
            self.retry(None, cx);
        }
    }

    /// Who answered turn `index`, where it was the stronger of the two.
    pub(super) fn with_stronger(&self, index: usize) -> Option<&SharedString> {
        let turn = self.turns.get(index)?;
        (turn.by == By::Stronger).then(|| self.tiered()).flatten()?;
        Some(&self.tiered()?.names.then)
    }

    /// The model of the newest answer, and whether the stronger of two
    /// took over, for tests.
    #[cfg(all(test, feature = "server-tests"))]
    pub(in crate::shell) fn answered_by(&self) -> Option<(&str, bool)> {
        let turn = self.turns.last()?;
        Some((&turn.model, turn.by == By::Stronger))
    }

    pub(super) fn stronger_button(
        &self,
        this: &WeakEntity<Self>,
        turn: &Turn,
        palette: &Palette,
    ) -> Option<impl IntoElement + use<>> {
        let said = self.may_ask_stronger(turn)?;
        let this = WeakEntity::clone(this);
        let (hover, strong) = (palette.hover_side, palette.work_text);
        Some(
            div()
                .id(("ask-stronger", turn.id))
                .debug_selector(|| "ask-stronger".to_owned())
                .h(px(24.))
                .px(px(S2))
                .flex()
                .items_center()
                .rounded(px(RADIUS))
                .small()
                .medium()
                .text_color(rgb(palette.muted))
                .cursor_pointer()
                .hover(move |d| d.bg(rgb(hover)).text_color(rgb(strong)))
                .tooltip(tip("Ask the stronger model the same question", None))
                .child(said)
                .on_click(move |_, _, cx| {
                    this.update(cx, Self::ask_stronger)
                        // The window closed meanwhile.
                        .ok();
                }),
        )
    }
}

/// "Haiku, then Sonnet".
pub(super) fn both(names: &Names) -> SharedString {
    format!("{}, then {}", names.first, names.then).into()
}

impl Asked {
    /// The stronger model, where that took the newest question over.
    pub(super) fn higher_now(
        &self,
        this: &WeakEntity<Assistant>,
        cx: &gpui::AsyncApp,
    ) -> Option<Box<str>> {
        let moved = this.read_with(cx, |assistant, _| {
            assistant
                .turns
                .last()
                .is_some_and(|turn| turn.by == By::Stronger)
        });
        // Its own copy: the answer goes on with it.
        self.higher.clone().filter(|_| moved.unwrap_or(false))
    }
}
