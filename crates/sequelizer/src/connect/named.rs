//! What a saved connection is called, changed where it is read, and which
//! connection an environment is part of, changed under its card: one added
//! to the wrong connection is moved, not made again.

use gpui::{
    AppContext as _, Context, Div, Focusable as _, ParentElement as _, SharedString, Styled as _,
    Window, div, prelude::*, px, rgb,
};
use sequelizer_store::{Joining, SavedConnection};

use super::form_view::note;
use super::saved::Asking;
use super::{Connections, engine_mark, guess};
use crate::assets::Icon;
use crate::field::{FieldEvent, TextField};
use crate::local::Local;
use crate::theme::Palette;
use crate::theme::size::{CONTROL, ICON, RADIUS, S1, S2, S3};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, icon_button, tip};
use crate::windows;

impl Connections {
    /// Whatever the card asked is let go.
    pub(super) fn ask_nothing(&mut self, cx: &mut Context<Self>) {
        self.card.asking = Asking::Nothing;
        cx.notify();
    }

    /// The connection's name over its card, and the way to change it.
    pub(super) fn name(
        &self,
        saved: &SavedConnection,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        // As high with its field as without: nothing under it moves.
        let line = div().h(px(CONTROL)).flex().items_center().gap(px(S1));
        let Asking::Name { field, problem, .. } = &self.card.asking else {
            return line
                .child(
                    div()
                        .min_w_0()
                        .heading()
                        .truncate()
                        .child(SharedString::from(saved.group.name.to_string())),
                )
                .child(
                    icon_button("rename-connection", Icon::Edit, palette.muted, palette)
                        .debug_selector(|| "rename-connection".to_owned())
                        .tooltip(tip("Rename", None))
                        .on_click(cx.listener(|page, _, window, cx| page.start_naming(window, cx))),
                );
        };
        line.gap(px(S2))
            // An entity handle is a cheap reference.
            .child(div().w(px(260.)).child(field.clone()))
            .child(
                Button::new("keep-name", "Rename")
                    .kind(Kind::Primary)
                    .render(palette)
                    .on_click(cx.listener(|page, _, _, cx| page.keep_name(cx))),
            )
            .child(
                Button::new("leave-name", "Cancel")
                    .kind(Kind::Quiet)
                    .render(palette)
                    .on_click(cx.listener(|page, _, _, cx| page.ask_nothing(cx))),
            )
            // A cheap reference to the text.
            .children(
                problem
                    .clone()
                    .map(|why| div().small().text_color(rgb(palette.danger)).child(why)),
            )
    }

    pub(super) fn start_naming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(saved) = self.selected_connection() else {
            return;
        };
        let name = saved.group.name.to_string();
        let field = cx.new(|cx| TextField::new(&name, cx));
        let events = cx.subscribe(&field, |page, _, event, cx| {
            if let FieldEvent::Submit = event {
                page.keep_name(cx);
            }
        });
        let place = field.read(cx).focus_handle(cx);
        window.focus(&place, cx);
        self.card.asking = Asking::Name {
            field,
            problem: None,
            _events: events,
        };
        cx.notify();
    }

    /// The name typed, kept for every environment; a blank one, or the
    /// same, changes nothing.
    pub(super) fn keep_name(&mut self, cx: &mut Context<Self>) {
        let (Asking::Name { field, .. }, Some(saved)) =
            (&self.card.asking, self.selected_connection())
        else {
            return;
        };
        let name: Box<str> = field.read(cx).text().trim().into();
        if name.is_empty() || name == saved.group.name {
            return self.ask_nothing(cx);
        }
        let group = saved.group.id;
        let renaming = cx
            .global::<Local>()
            .ask(move |store| store.rename_group(group, &name));
        cx.spawn(async move |page, cx| {
            let why = match renaming.await {
                Some(Ok(true)) => None,
                Some(Ok(false)) => Some("Another connection has that name.".to_owned()),
                Some(Err(error)) => Some(format!("It wasn’t renamed: {error}")),
                None => Some("Sequelizer’s own file isn’t available.".to_owned()),
            };
            page.update(cx, |page, cx| match (why, &mut page.card.asking) {
                (Some(why), Asking::Name { problem, .. }) => {
                    *problem = Some(why.into());
                    cx.notify();
                }
                (Some(_), _) => {}
                (None, _) => {
                    page.ask_nothing(cx);
                    // Every window says the new one.
                    cx.defer(windows::saved_changed);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Whether there is anywhere to move `saved` to.
    pub(super) fn can_move(&self, saved: &SavedConnection) -> bool {
        self.groups.len() > 1 || !self.is_last_of(saved)
    }

    /// Which connection the environment shown moves to: each of the
    /// others, or a new one.
    pub(super) fn moving(
        &self,
        saved: &SavedConnection,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let from = &saved.group.name;
        let alone = self.is_last_of(saved);
        let stays = if alone {
            format!(
                "It is {from}’s only environment: {from} goes, and its questions, dashboards and notes move along."
            )
        } else {
            format!("{from}’s questions, dashboards and notes stay with {from}.")
        };
        let choice = |id: usize| {
            div()
                .id(("move-to", id))
                .debug_selector(move || format!("move-to-{id}"))
                .h(px(36.))
                .flex()
                .items_center()
                .gap(px(S2))
                .px(px(S3))
                .rounded(px(RADIUS))
                .border_1()
                .border_color(rgb(palette.line))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(palette.hover)))
        };
        let others = self
            .groups
            .iter()
            .filter(|group| group.id != saved.group.id)
            .enumerate()
            .map(|(at, group)| {
                let to = group.id;
                let engine = self.saved.iter().flatten().find(|s| s.group.id == to);
                choice(at + 1)
                    .children(engine.map(|s| engine_mark(s.engine, 20., palette)))
                    .child(SharedString::from(group.name.to_string()))
                    .on_click(cx.listener(move |page, _, _, cx| page.move_shown(Some(to), cx)))
            });
        div()
            .pt(px(S3))
            .border_t_1()
            .border_color(rgb(palette.line))
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .title()
                            .child(format!("Move {} to which connection?", saved.place())),
                    )
                    .child(
                        Button::new("leave-move", "Cancel")
                            .render(palette)
                            .on_click(cx.listener(|page, _, _, cx| page.ask_nothing(cx))),
                    ),
            )
            .child(note(palette, stays))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(S2))
                    .children(others)
                    .children((!alone).then(|| {
                        choice(0)
                            .child(crate::ui::icon(Icon::Plus, ICON, palette.muted))
                            .child("A new connection")
                            .on_click(cx.listener(|page, _, _, cx| page.move_shown(None, cx)))
                    })),
            )
    }

    /// Moves the environment shown to connection `to`, or to a new one
    /// called after its database.
    pub(super) fn move_shown(&self, to: Option<i64>, cx: &Context<Self>) {
        let Some(saved) = self.selected_connection() else {
            return;
        };
        let id = saved.id;
        // Copied: names are compared, not kept.
        let taken: Vec<Box<str>> = self.groups.iter().map(|g| g.name.clone()).collect();
        let name = guess::new_name(&saved.database, &saved.host, &taken);
        let moving = cx.global::<Local>().ask(move |store| {
            store.move_between(id, to.map_or(Joining::New(&name), Joining::Group))
        });
        cx.spawn(async move |page, cx| {
            let why = match moving.await {
                Some(Ok(())) => None,
                Some(Err(error)) => Some(format!("It wasn’t moved: {error}")),
                None => Some("Sequelizer’s own file isn’t available.".to_owned()),
            };
            page.update(cx, |page, cx| {
                page.ask_nothing(cx);
                match why {
                    Some(why) => page.card.wrong(why.into()),
                    // Its window, and every list, follow.
                    None => cx.defer(windows::saved_changed),
                }
            })
            .ok();
        })
        .detach();
    }
}
