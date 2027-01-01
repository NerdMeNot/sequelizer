//! Settings › General, under the model: whether a cheaper one of the same
//! provider's goes first, and which. Nothing is offered where there is
//! none cheap enough to be worth asking twice.

use gpui::{
    AnyElement, Context, IntoElement, ParentElement, Styled, anchored, deferred, div, prelude::*,
    px, rgb,
};
use sequelizer_ai::{ModelInfo, cheaper, times_less};
use sequelizer_store::Tier;

use super::general::{ON_OFF, said_row};
use super::{Editing, Saved, Settings};
use crate::ai::{self, Names};
use crate::assets::Icon;
use crate::theme::Palette;
use crate::theme::size::{CONTROL, S1, S2};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, menu_panel, pick_row, segmented};

/// How wide the list of models is: a long name and its price, both whole.
const LIST: f32 = 360.;

/// "a twentieth", of a price so many times more.
fn part(times: f64) -> String {
    let named = [
        (3., "a third"),
        (4., "a quarter"),
        (5., "a fifth"),
        (10., "a tenth"),
        (20., "a twentieth"),
    ];
    let times = times.round();
    named
        .iter()
        .find(|(of, _)| (times - of).abs() < 0.5)
        .map_or_else(|| format!("1/{times:.0}"), |(_, said)| (*said).to_owned())
}

/// The models that may go before `model`, that `first` among them.
fn offered(model: &str, first: &str) -> Vec<ModelInfo<'static>> {
    let Some((vendor, id)) = model.split_once('/') else {
        return Vec::new();
    };
    let mut offered = cheaper(vendor, id);
    let picked = super::catalog_model(first);
    if let Some(picked) = picked
        && !offered.iter().any(|model| model.id() == picked.id())
    {
        offered.push(picked);
    }
    offered
}

impl Settings {
    /// "Cheaper model first", and which one once it is on.
    pub(super) fn tier_rows(
        &self,
        saved: &Saved,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(model) = saved.model.as_deref() else {
            return Vec::new();
        };
        let Some(first) = ai::first_for(saved.first.as_deref(), model) else {
            return Vec::new();
        };
        let Names {
            first: short,
            then: strong,
        } = Names::of(&first, model);
        let name = ai::called(&first);
        let said = match saved.tier {
            None => format!("{name} would answer, and {strong} when it isn\u{2019}t sure"),
            Some(Tier::First) => format!("{strong} takes over when {short} isn\u{2019}t sure"),
            Some(Tier::Stronger) => format!("In Converse you picked {strong}, always"),
            Some(Tier::Cheaper) => format!("In Converse you picked {short}, always"),
        };
        let switch = segmented(
            palette,
            "ai-tier",
            ON_OFF,
            saved.tier.is_some(),
            cx,
            |_, on, _, cx| Self::turn_tier(on.then_some(Tier::First), cx),
        );
        let row = said_row(Icon::Scales, "Cheaper model first", said, switch, palette);
        let which = saved.tier.is_some().then(|| {
            let times = (model.split_once('/').zip(first.split_once('/')))
                .and_then(|((vendor, then), (_, first))| times_less(vendor, first, then));
            let said = times.map_or_else(
                || name.to_string(),
                |times| format!("{name}, about {} of {strong}\u{2019}s price", part(times)),
            );
            let change = self.first_button(model, &first, palette, cx);
            said_row(None, "Answers first", said, change, palette).into_any_element()
        });
        std::iter::once(row.into_any_element())
            .chain(which)
            .collect()
    }

    /// Change, and the models it lists under it; nothing where there is
    /// only the one.
    fn first_button(
        &self,
        model: &str,
        first: &str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let offered = offered(model, first);
        let several = offered.len() > 1;
        let list = (several && self.editing == Some(Editing::First)).then(|| {
            let (vendor, then) = model.split_once('/').unwrap_or_default();
            let rows = offered.into_iter().enumerate().map(|(at, listed)| {
                let reference = format!("{vendor}/{}", listed.id());
                let price = times_less(vendor, listed.id(), then)
                    .map_or_else(String::new, |times| format!("{} of the price", part(times)));
                let on = reference == first;
                pick_row(
                    ("first-model", at),
                    listed.display_name().to_owned(),
                    price,
                    on,
                    palette,
                )
                .debug_selector(move || format!("first-model-{at}"))
                .on_click(cx.listener(move |_, _, _, cx| {
                    // The click may come again: it keeps its own.
                    let picked = reference.clone();
                    Self::keep_answering(
                        move |store| store.set_ai_first_model(sequelizer_ai::ANSWERS, &picked),
                        cx,
                    );
                }))
            });
            let heads = format!(
                "{}\u{2019}s models that cost much less than {}",
                sequelizer_ai::display_name(vendor),
                ai::called(model)
            );
            div()
                .absolute()
                .top(px(CONTROL + S1))
                .right_0()
                .child(deferred(
                    anchored()
                        .anchor(gpui::Anchor::TopRight)
                        .snap_to_window()
                        .child(
                            menu_panel(palette)
                                .occlude()
                                .w(px(LIST))
                                .on_mouse_down_out(cx.listener(|settings, _, _, cx| {
                                    settings.editing = None;
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .px(px(S2))
                                        .py(px(S1))
                                        .caption()
                                        .text_color(rgb(palette.muted))
                                        .child(heads),
                                )
                                .children(rows),
                        ),
                ))
        });
        div().relative().flex_none().when(several, |d| {
            d.child(
                Button::new("pick-first", "Change")
                    .kind(Kind::Quiet)
                    .render(palette)
                    .debug_selector(|| "pick-first".to_owned())
                    .on_click(cx.listener(|settings, _, _, cx| {
                        settings.editing = Some(Editing::First);
                        cx.notify();
                    })),
            )
            .children(list)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_price_is_said_as_a_part_of_the_other() {
        assert_eq!(part(20.), "a twentieth");
        assert_eq!(part(3.2), "a third");
        assert_eq!(part(41.), "1/41");
    }

    #[test]
    fn the_one_in_use_is_always_listed() {
        let ids = |first| -> Vec<&str> {
            offered("anthropic/claude-sonnet-5-5", first)
                .into_iter()
                .map(ModelInfo::id)
                .collect()
        };
        assert_eq!(ids("anthropic/claude-haiku-5-5"), ["claude-haiku-5-5"]);
        assert_eq!(
            ids("anthropic/claude-haiku-4-5"),
            ["claude-haiku-5-5", "claude-haiku-4-5"]
        );
    }
}
