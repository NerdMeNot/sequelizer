//! Server settings (the `V_AdminSettings` board): the settings worth a
//! look first, each with why and a common value; then those changed from
//! their defaults; then all, filtered. Each shows its value, its default
//! and when a change takes effect. A setting that takes effect on reload
//! or in new sessions can be changed here (`ALTER SYSTEM`, then a reload),
//! shown as SQL and confirmed; one that needs a restart is only copied, as
//! a restart is not something to do from a GUI. A login that may not
//! change settings still reads them, and is told what it would take.

use gpui::{
    AnyElement, ClipboardItem, Context, Div, Entity, Focusable as _, IntoElement, ParentElement,
    SharedString, Styled, Subscription, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::admin::{AreaKey, Effect, Setting};
use sequelizer_pg::settings::setting_sql;

use super::sessions::note_card;
use super::{Action, AdminView, Got};
use crate::field::{FieldEvent, TextField};
use crate::theme::Palette;
use crate::theme::size::{RADIUS, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, segmented};

/// The most settings drawn at once; a filter finds the rest.
const SHOWN: usize = 100;

/// Which settings the page lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Shown {
    #[default]
    Worth,
    Changed,
    All,
}

/// The page's choice of settings, and its filter once All is picked.
#[derive(Default)]
pub(super) struct Listing {
    shown: Shown,
    filter: Option<(Entity<TextField>, Subscription)>,
}

impl Shown {
    fn keeps(self, setting: &Setting, filter: &str) -> bool {
        match self {
            Self::Worth => setting.why.is_some(),
            Self::Changed => setting.changed || setting.pending,
            Self::All => {
                filter.is_empty()
                    || setting.name.contains(filter)
                    || setting.description.to_lowercase().contains(filter)
            }
        }
    }
}

impl AdminView {
    fn pick_shown(&mut self, shown: Shown, window: &mut Window, cx: &mut Context<Self>) {
        self.listing.shown = shown;
        if shown == Shown::All && self.listing.filter.is_none() {
            let appearance = self.appearance;
            let field = cx.new(|cx| {
                TextField::new("", cx)
                    .with_placeholder("Filter by name or description")
                    .with_appearance(appearance)
            });
            let events = cx.subscribe_in(&field, window, |_, _, event, _, cx| match event {
                FieldEvent::Changed | FieldEvent::Submit => cx.notify(),
            });
            field.read(cx).focus_handle(cx).focus(window, cx);
            self.listing.filter = Some((field, events));
        }
        cx.notify();
    }

    pub(super) fn settings_page(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        if self.connection().is_none() {
            return self.signed_in_card(palette, cx);
        }
        let settings = match &self.settings {
            Got::Ready(settings, _) => settings,
            Got::Failed(message) => {
                return note_card(
                    "The server's settings couldn't be read",
                    message.to_string(),
                    palette.danger,
                    palette,
                );
            }
            Got::Nothing => return div().into_any_element(),
        };
        let shown = self.listing.shown;
        let filter = match (&self.listing.filter, shown) {
            (Some((field, _)), Shown::All) => field.read(cx).text().trim().to_lowercase(),
            _ => String::new(),
        };
        let kept: Vec<&Setting> = settings
            .iter()
            .filter(|setting| shown.keeps(setting, &filter))
            .collect();
        let may_any = settings.iter().any(|setting| setting.may);
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .children((!may_any).then(|| self.read_only_card(palette, cx)))
            .child(self.settings_bar(settings, palette, cx))
            .child(if kept.is_empty() {
                note_card(
                    match shown {
                        Shown::Worth => "✓ No setting stands out",
                        Shown::Changed => "Every setting is at its default",
                        Shown::All => "No setting matches",
                    },
                    match shown {
                        Shown::Worth => "Nothing in this server's configuration looks risky or \
                                         behind for how it is used."
                            .to_owned(),
                        Shown::Changed => "Nothing has been set in postgresql.conf, by ALTER \
                                           SYSTEM or on the command line."
                            .to_owned(),
                        Shown::All => format!("Nothing is named or described with “{filter}”."),
                    },
                    palette.ok,
                    palette,
                )
            } else {
                Self::settings_card(&kept, palette, cx)
            })
            .children((kept.len() > SHOWN).then(|| {
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(format!(
                        "The first {SHOWN} of {} are shown: filter to find the rest.",
                        kept.len()
                    ))
            }))
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(sequelizer_pg::settings::SOURCES),
            )
            .into_any_element()
    }

    /// Worth a look, Changed from default or All, the counts, and the
    /// filter once All is picked.
    fn settings_bar(&self, settings: &[Setting], palette: &Palette, cx: &Context<Self>) -> Div {
        let shown = self.listing.shown;
        let worth = settings.iter().filter(|s| s.why.is_some()).count();
        let changed = settings.iter().filter(|s| s.changed || s.pending).count();
        div()
            .flex()
            .items_center()
            .gap(px(S3))
            .child(segmented(
                palette,
                "admin-settings-shown",
                [
                    (Shown::Worth, "Worth a look", None),
                    (Shown::Changed, "Changed from default", None),
                    (Shown::All, "All", None),
                ],
                shown,
                cx,
                Self::pick_shown,
            ))
            .child(
                div()
                    .small()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(format!(
                        "{worth} worth a look · {changed} changed · {} in all",
                        settings.len()
                    )),
            )
            .children(
                self.listing
                    .filter
                    .as_ref()
                    .filter(|_| shown == Shown::All)
                    // Entity handles are cheap references.
                    .map(|(field, _)| div().w(px(280.)).child(field.clone())),
            )
    }

    fn read_only_card(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let login = self.login().unwrap_or("This login");
        let needs = self
            .access
            .as_ref()
            .and_then(|access| access.area(AreaKey::Settings))
            .and_then(|area| area.needs.as_deref());
        super::sessions::note_card_with(
            "Read only: this login may not change settings",
            format!(
                "{login} sees every setting and its value. Changing one takes a superuser, or \
                 ALTER SYSTEM granted for that setting (PostgreSQL 15 and later). Each \
                 setting's SQL is here to copy for someone who can.{}",
                needs.map_or_else(String::new, |needs| {
                    let end = if needs.ends_with([';', '.']) { "" } else { "." };
                    format!(" A DBA can run {needs}{end}")
                })
            ),
            palette.warning,
            self.reconnect_button("admin-settings-sibling", palette, cx),
            palette,
        )
    }

    fn settings_card(kept: &[&Setting], palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let head = div()
            .px(px(S4))
            .py(px(S2))
            .flex()
            .gap(px(S3))
            .small()
            .semibold()
            .text_color(rgb(palette.muted))
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(div().flex_1().min_w_0().child("Setting"))
            .child(div().w(px(EFFECT)).flex_none().child("Takes effect"))
            .child(div().w(px(ACTIONS)).flex_none());
        crate::shell::table::card(palette)
            .debug_selector(|| "admin-settings".to_owned())
            .flex()
            .flex_col()
            .child(head)
            .children(
                kept.iter()
                    .take(SHOWN)
                    .enumerate()
                    .map(|(index, setting)| Self::setting_row(index, setting, palette, cx)),
            )
            .into_any_element()
    }

    /// One setting: its name, values, when it takes effect and what can
    /// be done, then why it is worth a look (or what it does) on a line
    /// of its own, as wide as the card, so it reads at any width.
    fn setting_row(index: usize, setting: &Setting, palette: &Palette, cx: &Context<Self>) -> Div {
        let worth = setting.why.is_some();
        let line = div()
            .flex()
            .items_start()
            .gap(px(S3))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .mono()
                    .truncate()
                    .when(worth, crate::theme::ty::Type::semibold)
                    .child(setting.name.to_string()),
            )
            .child(
                div()
                    .w(px(EFFECT))
                    .flex_none()
                    .flex()
                    .child(effect_chip(setting.effect, palette)),
            )
            .child(Self::setting_actions(index, setting, palette, cx));
        div()
            .px(px(S4))
            .py(px(S2))
            .flex()
            .flex_col()
            .gap(px(S1))
            .when(index > 0, |d| {
                d.border_t_1().border_color(rgb(palette.line))
            })
            .child(line)
            .child(Self::values(setting, palette))
            .child(
                div()
                    .body()
                    .text_color(rgb(if worth {
                        palette.work_text
                    } else {
                        palette.muted
                    }))
                    .child(
                        setting
                            .why
                            .as_deref()
                            .unwrap_or(&setting.description)
                            .to_owned(),
                    ),
            )
    }

    /// Now and the default, on a line under the name: the name keeps the
    /// row's width however narrow the page is.
    fn values(setting: &Setting, palette: &Palette) -> Div {
        div()
            .flex()
            .flex_wrap()
            .items_baseline()
            .gap(px(S3))
            .small()
            .child(
                div()
                    .flex()
                    .gap(px(S1))
                    .child(div().text_color(rgb(palette.muted)).child("Now"))
                    .child(
                        div()
                            .mono()
                            .when(setting.changed, |d| d.text_color(rgb(palette.accent)))
                            .child(setting.value.to_string()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(S1))
                    .text_color(rgb(palette.muted))
                    .child("Default")
                    .child(div().mono().child(setting.default.to_string())),
            )
            .children(setting.pending.then(|| {
                div()
                    .text_color(rgb(palette.warning))
                    .child("changed; waits for a restart")
            }))
    }

    /// Change… for a setting this login may change without a restart;
    /// Copy SQL for the rest, with why it isn't changed here.
    fn setting_actions(
        index: usize,
        setting: &Setting,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let cell = div()
            .w(px(ACTIONS))
            .flex_none()
            .flex()
            .flex_col()
            .items_end()
            .gap(px(S1));
        let note =
            |words: &'static str| div().caption().text_color(rgb(palette.muted)).child(words);
        let target = setting.suggest.as_deref().unwrap_or(&setting.value);
        let sql = SharedString::from(setting_sql(&setting.name, Some(target)));
        let copy = Button::new(
            SharedString::from(format!("setting-{index}-copy")),
            "Copy SQL",
        )
        .kind(Kind::Quiet)
        .small()
        .render(palette)
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(sql.to_string()));
        });
        match setting.effect {
            Effect::Fixed => cell.child(note("Fixed when the server was built.")),
            Effect::Restart => cell
                .child(copy)
                .child(note("Needs a restart: not from a GUI.")),
            Effect::Reload | Effect::NewSessions if !setting.may => cell.child(copy),
            Effect::Reload | Effect::NewSessions => {
                let action = Action::Setting {
                    name: Box::clone(&setting.name),
                    value: Some(target.into()),
                };
                cell.child(
                    Button::new(
                        SharedString::from(format!("setting-{index}-change")),
                        "Change…",
                    )
                    .kind(if setting.why.is_some() {
                        Kind::Secondary
                    } else {
                        Kind::Quiet
                    })
                    .small()
                    .render(palette)
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.ask(action.clone(), window, cx);
                    })),
                )
            }
        }
    }

    /// The setting being changed: its value now and its default, the new
    /// value typed, when it takes effect, and Reset to default.
    pub(super) fn setting_body(
        &self,
        confirm: &super::Confirm,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let Action::Setting { name, value } = &confirm.action else {
            return div();
        };
        let setting = self
            .settings
            .ready()
            .and_then(|all| all.iter().find(|s| s.name == *name));
        let effect = setting.map_or("", |s| match s.effect {
            Effect::Reload => "Takes effect for every session once the configuration reloads.",
            Effect::NewSessions => "Takes effect in sessions opened after the reload.",
            Effect::Restart | Effect::Fixed => "",
        });
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .children(setting.map(|s| {
                div().body().child(format!(
                    "Now {}; its default is {}. {}",
                    s.value,
                    s.default,
                    s.why.as_deref().unwrap_or(&s.description)
                ))
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(div().flex_1().children(
                        // Entity handles are cheap references.
                        confirm.value.clone().filter(|_| value.is_some()),
                    ))
                    .when(value.is_none(), |d| {
                        d.child(
                            div()
                                .flex_1()
                                .p(px(S2))
                                .rounded(px(RADIUS))
                                .bg(rgb(palette.stripe))
                                .body()
                                .child("Back to its default"),
                        )
                    })
                    .child(
                        Button::new(
                            "setting-default",
                            if value.is_some() {
                                "Reset to default"
                            } else {
                                "Type a value"
                            },
                        )
                        .kind(Kind::Quiet)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|view, _, _, cx| view.toggle_default(cx))),
                    ),
            )
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(format!(
                        "{effect} Written to postgresql.auto.conf, which outlasts a restart. Kept \
                         in this Mac's audit log."
                    )),
            )
    }

    /// Switches the change between the typed value and the default.
    fn toggle_default(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = &self.confirm else {
            return;
        };
        let typed = confirm
            .value
            .as_ref()
            .map(|field| Box::<str>::from(field.read(cx).text()));
        let next = match &confirm.action {
            Action::Setting { value: Some(_), .. } => None,
            _ => typed,
        };
        self.revalue(next, cx);
    }
}

const EFFECT: f32 = 100.;
const ACTIONS: f32 = 150.;

/// When a change takes effect, as a chip: restart in the warning colour.
fn effect_chip(effect: Effect, palette: &Palette) -> Div {
    let ink = match effect {
        Effect::Restart => palette.warning,
        Effect::Reload | Effect::NewSessions | Effect::Fixed => palette.muted,
    };
    div()
        .px(px(S2))
        .rounded(px(RADIUS))
        .bg(rgb(palette.chip))
        .small()
        .text_color(rgb(ink))
        .child(effect.words())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setting(name: &str, changed: bool, why: Option<&str>) -> Setting {
        Setting {
            name: name.into(),
            value: "0".into(),
            default: "0".into(),
            effect: Effect::Reload,
            changed,
            pending: false,
            description: "Sets the maximum allowed idle time.".into(),
            why: why.map(Into::into),
            suggest: None,
            may: true,
        }
    }

    #[test]
    fn each_choice_keeps_its_settings() {
        let worth = setting(
            "idle_in_transaction_session_timeout",
            false,
            Some("no limit"),
        );
        let changed = setting("work_mem", true, None);
        let plain = setting("search_path", false, None);
        assert!(Shown::Worth.keeps(&worth, ""));
        assert!(!Shown::Worth.keeps(&changed, ""));
        assert!(Shown::Changed.keeps(&changed, ""));
        assert!(!Shown::Changed.keeps(&plain, ""));
        assert!(Shown::All.keeps(&plain, "search"));
        assert!(Shown::All.keeps(&plain, "idle time"));
        assert!(!Shown::All.keeps(&plain, "wal"));
    }
}
