//! A Kubernetes context and namespace, picked from lists `kubectl` gives.
//! Contexts are asked for as Kubernetes is picked: that is only its own
//! settings. Namespaces are asked of the cluster, which may have the person
//! sign in, so only as their list is opened. Either can be typed instead.

use gpui::{
    AnyElement, Context, Div, Entity, IntoElement as _, SharedString, Task, div, prelude::*, px,
    rgb,
};
use sequelizer_net::WayFailure;
use sequelizer_net::cluster::{self, Contexts};

use super::form::{Form, Menu};
use super::form_view::{labeled, note, row};
use super::save_as::{above, panel};
use super::through::typed;
use crate::assets::Icon;
use crate::field::TextField;
use crate::io::Io;
use crate::theme::Palette;
use crate::theme::size::{CONTROL, HAIR, RADIUS, S1, S2, S3};
use crate::theme::ty::Type as _;
use crate::ui::icon_button;

/// How tall a list grows before it scrolls.
const LIST: f32 = 240.;
const ROW: f32 = 28.;

/// Something `kubectl` was asked for.
#[derive(Default)]
enum Asked<T> {
    #[default]
    Not,
    /// Dropped, its answer is no longer waited for.
    Asking {
        _task: Task<()>,
    },
    Told(T),
    Failed(SharedString),
}

/// What is known of the person's clusters, on one form.
#[derive(Default)]
pub(super) struct Clusters {
    contexts: Asked<Contexts>,
    namespaces: Asked<Vec<Box<str>>>,
    /// The context the namespaces are of.
    of: Option<Box<str>>,
}

/// Those that `typed` finds; all of them where it is one, or finds none.
fn found<'a>(names: &'a [Box<str>], typed: &str) -> Vec<&'a str> {
    let needle = typed.to_lowercase();
    let all = || names.iter().map(|name| &**name);
    let some: Vec<&str> = all()
        .filter(|name| name.to_lowercase().contains(&needle))
        .collect();
    if some.is_empty() || some.contains(&typed) {
        all().collect()
    } else {
        some
    }
}

impl Form {
    /// Asks for the contexts, unless they are known or on their way.
    pub(super) fn ask_contexts(&mut self, cx: &Context<Self>) {
        if matches!(
            self.through.clusters.contexts,
            Asked::Asking { .. } | Asked::Told(_)
        ) {
            return;
        }
        let Some(io) = cx.try_global::<Io>() else {
            return;
        };
        let asking = io.spawn(cluster::contexts());
        let task = cx.spawn(async move |form, cx| {
            // The app is quitting.
            let Ok(told) = asking.await else { return };
            // The form closed first.
            form.update(cx, |form, cx| form.contexts_told(told, cx))
                .ok();
        });
        self.through.clusters.contexts = Asked::Asking { _task: task };
    }

    /// A new connection is to the current one from then on, by its name:
    /// "the current one" would be another the day the person switches, and
    /// a query meant for staging would reach production.
    pub(super) fn contexts_told(
        &mut self,
        told: Result<Contexts, WayFailure>,
        cx: &mut Context<Self>,
    ) {
        self.through.clusters.contexts = match told {
            Ok(contexts) => {
                let field = &self.through.context;
                if let Some(current) = &contexts.current
                    && !self.is_edit()
                    && typed(field, cx).is_none()
                {
                    field.update(cx, |field, cx| field.set_text(current, cx));
                }
                Asked::Told(contexts)
            }
            Err(why) => Asked::Failed(why.message.to_string().into()),
        };
        self.edited(cx);
    }

    /// Asks for the namespaces of the context typed, unless they are known
    /// or on their way.
    fn ask_namespaces(&mut self, cx: &Context<Self>) {
        let context = typed(&self.through.context, cx);
        let known = matches!(
            self.through.clusters.namespaces,
            Asked::Asking { .. } | Asked::Told(_)
        );
        if known && self.through.clusters.of == context {
            return;
        }
        let Some(io) = cx.try_global::<Io>() else {
            return;
        };
        // One for the thread that asks, one to know whose they are.
        self.through.clusters.of.clone_from(&context);
        let asking = io.spawn(async move { cluster::namespaces(context.as_deref()).await });
        let task = cx.spawn(async move |form, cx| {
            // The app is quitting.
            let Ok(told) = asking.await else { return };
            form.update(cx, |form, cx| {
                form.through.clusters.namespaces = match told {
                    Ok(names) => Asked::Told(names),
                    Err(why) => Asked::Failed(plainly(&why.message)),
                };
                cx.notify();
            })
            // The form closed first.
            .ok();
        });
        self.through.clusters.namespaces = Asked::Asking { _task: task };
    }

    /// Asks for what `menu`, just opened, lists.
    pub(super) fn ask_for(&mut self, menu: Menu, cx: &Context<Self>) {
        match menu {
            Menu::Context => self.ask_contexts(cx),
            Menu::Namespace => self.ask_namespaces(cx),
            Menu::Environment | Menu::Database => {}
        }
    }

    pub(super) fn cluster_part(&self, body: Div, palette: &Palette, cx: &Context<Self>) -> Div {
        let fields = &self.through;
        // Known before anything is connected to: kubectl isn't here, say.
        let said = match &self.through.clusters.contexts {
            Asked::Failed(why) => note(palette, why),
            _ => note(
                palette,
                "Sequelizer runs kubectl port-forward while a connection uses it.",
            ),
        };
        body.child(said).child(row([
            (
                1.,
                self.listed("Context", &fields.context, Menu::Context, palette, cx),
            ),
            (
                1.,
                self.listed("Namespace", &fields.namespace, Menu::Namespace, palette, cx),
            ),
        ]))
    }

    /// A field to type in, with a list to pick from at its end.
    fn listed(
        &self,
        name: &'static str,
        field: &Entity<TextField>,
        menu: Menu,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let open = icon_button(name, Icon::ChevronDown, palette.muted, palette)
            .size(px(CONTROL - 2. * HAIR - 2.))
            .debug_selector(|| format!("list-{name}"))
            .on_click(cx.listener(move |form, event, window, cx| {
                form.press_menu(menu, event, window, cx);
            }));
        div()
            .relative()
            .child(labeled(palette, name, None, field, false))
            .child(
                div()
                    .absolute()
                    // Inside the field's own edge, and the red one's room.
                    .bottom(px(HAIR + 1.))
                    .right(px(HAIR + 1.))
                    .bg(rgb(palette.work))
                    .child(open),
            )
            .children((self.menu == Some(menu)).then(|| above(self.names_menu(menu, palette, cx))))
            .into_any_element()
    }

    fn names_menu(&self, menu: Menu, palette: &Palette, cx: &Context<Self>) -> gpui::Stateful<Div> {
        let clusters = &self.through.clusters;
        let (field, names, current) = if menu == Menu::Context {
            let (names, current) = match &clusters.contexts {
                Asked::Told(told) => (Ok(&*told.names), told.current.as_deref()),
                Asked::Failed(why) => (Err(why), None),
                Asked::Not | Asked::Asking { .. } => return waiting(menu, palette, cx),
            };
            (&self.through.context, names, current)
        } else {
            let names = match &clusters.namespaces {
                Asked::Told(names) => Ok(&**names),
                Asked::Failed(why) => Err(why),
                Asked::Not | Asked::Asking { .. } => return waiting(menu, palette, cx),
            };
            (&self.through.namespace, names, None)
        };
        let names = match names {
            Ok([]) if menu == Menu::Context => {
                return said(menu, "kubectl knows of no cluster yet.", None, palette, cx);
            }
            Ok([]) => return said(menu, "It has none.", None, palette, cx),
            Ok(names) => names,
            // A cheap reference to the text.
            Err(why) => {
                return said(
                    menu,
                    "Type its name instead.",
                    Some(why.clone()),
                    palette,
                    cx,
                );
            }
        };
        let typed = field.read(cx).text().trim();
        let rows = found(names, typed)
            .into_iter()
            .enumerate()
            .map(|(at, name)| {
                let on = name == typed;
                let picked: SharedString = name.to_owned().into();
                div()
                    .id(("name", at))
                    .h(px(ROW))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .px(px(S2))
                    .rounded(px(RADIUS))
                    .cursor_pointer()
                    .when(on, |d| d.bg(rgb(palette.dock)))
                    .when(!on, |d| d.hover(|s| s.bg(rgb(palette.hover))))
                    // A cheap reference to the text.
                    .child(div().flex_1().min_w_0().truncate().child(picked.clone()))
                    .children((current == Some(name)).then(|| {
                        div()
                            .flex_none()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child("Current")
                    }))
                    .on_click(cx.listener(move |form, _, _, cx| form.pick_name(menu, &picked, cx)))
            });
        panel("names-menu", 280., palette, cx).child(
            div()
                .id("names")
                .max_h(px(LIST))
                .overflow_y_scroll()
                .p(px(S1))
                .flex()
                .flex_col()
                .children(rows),
        )
    }

    fn pick_name(&mut self, menu: Menu, name: &str, cx: &mut Context<Self>) {
        self.menu = None;
        let fields = &self.through;
        if menu == Menu::Namespace {
            fields
                .namespace
                .update(cx, |field, cx| field.set_text(name, cx));
        } else if typed(&fields.context, cx).as_deref() != Some(name) {
            fields
                .context
                .update(cx, |field, cx| field.set_text(name, cx));
            // It was another cluster's.
            fields
                .namespace
                .update(cx, |field, cx| field.set_text("", cx));
        }
        self.edited(cx);
    }
}

/// Why the namespaces aren't known: most often this one reason, which
/// Kubernetes takes four lines to say.
fn plainly(message: &str) -> SharedString {
    if message.contains("(Forbidden)") {
        "This login may not list the namespaces here.".into()
    } else {
        message.to_owned().into()
    }
}

fn waiting(menu: Menu, palette: &Palette, cx: &Context<Form>) -> gpui::Stateful<Div> {
    said(menu, "Asking kubectl…", None, palette, cx)
}

/// A list with nothing to pick: why, and what to do.
fn said(
    menu: Menu,
    words: &'static str,
    why: Option<SharedString>,
    palette: &Palette,
    cx: &Context<Form>,
) -> gpui::Stateful<Div> {
    let id = if menu == Menu::Context {
        "contexts-said"
    } else {
        "namespaces-said"
    };
    panel(id, 280., palette, cx).child(
        div()
            .px(px(S3))
            .py(px(S2))
            .flex()
            .flex_col()
            .gap(px(S1))
            .children(why.map(|why| div().small().child(why)))
            .child(div().small().text_color(rgb(palette.muted)).child(words)),
    )
}

#[cfg(test)]
mod tests {
    use gpui::{App, TestAppContext};
    use sequelizer_engine::ConnectProblem;

    use super::super::through::Via;
    use super::*;

    #[test]
    fn a_list_narrows_as_a_name_is_typed_and_opens_whole_on_one() {
        let names = ["billing", "shop", "shop-test"].map(Into::into);
        assert_eq!(found(&names, "SHOP"), ["shop", "shop-test"]);
        for typed in ["", "shop", "nothing"] {
            assert_eq!(found(&names, typed).len(), 3, "{typed}");
        }
    }

    #[test]
    fn a_login_that_may_not_list_is_told_so_in_a_line() {
        let refused = "kubectl: Error from server (Forbidden): namespaces is forbidden: User";
        assert!(plainly(refused).starts_with("This login may not"));
        assert_eq!(&*plainly("kubectl: no route"), "kubectl: no route");
    }

    #[gpui::test]
    fn a_connection_keeps_the_cluster_it_was_made_for(cx: &mut TestAppContext) {
        let (form, cx) =
            cx.add_window_view(|_, cx| Form::new(None, Vec::new(), Vec::new(), true, cx));
        form.update(cx, |form, cx| {
            form.go_via(Via::Kubernetes, cx);
            let told = |current: &str| {
                Ok(Contexts {
                    names: vec!["eu".into(), "us".into()],
                    current: Some(current.into()),
                })
            };
            form.contexts_told(told("eu"), cx);
            let context = |form: &Form, cx: &App| typed(&form.through.context, cx);
            assert_eq!(context(form, cx).as_deref(), Some("eu"));
            // One already there is the person's.
            form.contexts_told(told("us"), cx);
            assert_eq!(context(form, cx).as_deref(), Some("eu"));
            form.pick_name(Menu::Namespace, "shop", cx);
            form.pick_name(Menu::Context, "eu", cx);
            let namespace = |form: &Form, cx: &App| typed(&form.through.namespace, cx);
            assert_eq!(namespace(form, cx).as_deref(), Some("shop"));
            // Another cluster's namespaces are its own.
            form.pick_name(Menu::Context, "us", cx);
            assert_eq!(namespace(form, cx), None);
            let gone = WayFailure {
                problem: ConnectProblem::HelperMissing,
                message: "no kubectl".into(),
                host_key: None,
            };
            form.contexts_told(Err(gone), cx);
            assert_eq!(context(form, cx).as_deref(), Some("us"));
        });
    }
}
