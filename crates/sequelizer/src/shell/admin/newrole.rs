//! New role (the board's form on the left, the exact SQL on the right):
//! a role described in a few fields, the SQL it runs, what it will be
//! able to read, and Create (confirmed, audited) or the SQL to hand on.
//! The password is sent only as a SCRAM verifier, never shown or kept.

use gpui::{
    AnyElement, ClipboardItem, Context, Div, Entity, Focusable, IntoElement, ParentElement, Styled,
    Subscription, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::admin::{AreaKey, Level};
use sequelizer_engine::roles::{NewRole, Reach, Roles, date_problem, name_problem};
use sequelizer_pg::roles::{RolePlan, plan_role};

use super::{Action, AdminView};
use crate::field::{FieldEvent, TextField};
use crate::shell::table::card;
use crate::theme::Palette;
use crate::theme::size::{RADIUS, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, segmented};
use crate::units;

/// The form's fields and choices.
pub(in crate::shell) struct Form {
    name: Entity<TextField>,
    password: Entity<TextField>,
    until: Entity<TextField>,
    limit: Entity<TextField>,
    timeout: Entity<TextField>,
    login: bool,
    read_only: bool,
    group: Option<Box<str>>,
    /// What the chosen group reads, once asked: for which group.
    reach: Option<(Option<Box<str>>, Reach)>,
    reaching: Option<Task<()>>,
    _events: Vec<Subscription>,
}

/// What's wrong with the form, per field; empty when it can be created.
#[derive(Debug, Default, PartialEq, Eq)]
struct Problems {
    /// No name typed yet: not a mistake, but nothing to create.
    unnamed: bool,
    name: Option<&'static str>,
    until: Option<&'static str>,
    limits: Option<&'static str>,
}

impl Problems {
    const fn any(&self) -> bool {
        self.unnamed || self.name.is_some() || self.until.is_some() || self.limits.is_some()
    }
}

/// The role a form describes, and what's wrong with it.
fn described(
    name: &str,
    password: &str,
    until: &str,
    limit: &str,
    timeout: &str,
    choices: (bool, bool, Option<&str>),
) -> (NewRole, Problems) {
    let (login, read_only, group) = (choices.0, choices.1, choices.2);
    let number = |text: &str| -> Result<Option<u32>, ()> {
        let text = text.trim();
        if text.is_empty() {
            Ok(None)
        } else {
            text.parse::<u32>().map(Some).map_err(|_| ())
        }
    };
    let (limit, timeout) = (number(limit), number(timeout));
    let until = until.trim();
    let unnamed = name.trim().is_empty();
    let problems = Problems {
        unnamed,
        name: (!unnamed).then(|| name_problem(name)).flatten(),
        until: (login && !until.is_empty())
            .then(|| date_problem(until))
            .flatten(),
        limits: (limit.is_err() || timeout.is_err())
            .then_some("Limits are whole numbers, or left empty for none."),
    };
    let role = NewRole {
        name: name.trim().into(),
        login,
        password: (!password.is_empty()).then(|| password.into()),
        valid_until: (!until.is_empty()).then(|| until.into()),
        member_of: group.map(Into::into),
        connection_limit: limit.ok().flatten(),
        statement_timeout_s: timeout.ok().flatten(),
        read_only,
    };
    (role, problems)
}

impl AdminView {
    pub(super) fn open_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let appearance = self.appearance;
        let mut field = |text: &str, placeholder: &'static str, mono: bool, secret: bool| {
            cx.new(|cx| {
                let field = TextField::new(text, cx)
                    .with_placeholder(placeholder)
                    .with_appearance(appearance);
                let field = if mono { field.mono() } else { field };
                if secret { field.secret() } else { field }
            })
        };
        let name = field("", "maria_analyst", true, false);
        let password = field("", "optional: sent only as a SCRAM verifier", false, true);
        let until = field("", "YYYY-MM-DD, optional", true, false);
        let limit = field("5", "none", true, false);
        let timeout = field("60", "none", true, false);
        let events = [&name, &password, &until, &limit, &timeout]
            .into_iter()
            .map(|f| {
                cx.subscribe_in(f, window, |_, _, event: &FieldEvent, _, cx| {
                    if *event == FieldEvent::Changed {
                        cx.notify();
                    }
                })
            })
            .collect();
        name.read(cx).focus_handle(cx).focus(window, cx);
        self.roles.form = Some(Form {
            name,
            password,
            until,
            limit,
            timeout,
            login: true,
            read_only: true,
            group: None,
            reach: None,
            reaching: None,
            _events: events,
        });
        self.ask_reach(cx);
    }

    /// Asks what the chosen group (or `PUBLIC`) may read.
    fn ask_reach(&mut self, cx: &Context<Self>) {
        // Kept to know which group the answer is for.
        let Some(group) = self.roles.form.as_ref().map(|form| form.group.clone()) else {
            return;
        };
        let Some(asking) = self
            .connection()
            // A second copy goes with the request.
            .map(|connection| connection.reach(group.clone()))
        else {
            return;
        };
        let Some(form) = &mut self.roles.form else {
            return;
        };
        form.reaching = Some(cx.spawn(async move |view, cx| {
            let Ok(reach) = asking.await else {
                return;
            };
            view.update(cx, |view, cx| {
                if let Some(form) = &mut view.roles.form {
                    form.reach = Some((group, reach));
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn pick_group(&mut self, group: Option<Box<str>>, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.roles.form {
            form.group = group;
        }
        self.ask_reach(cx);
        cx.notify();
    }

    fn pick_login(&mut self, login: bool, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.roles.form {
            form.login = login;
        }
        cx.notify();
    }

    fn pick_read_only(&mut self, read_only: bool, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.roles.form {
            form.read_only = read_only;
        }
        cx.notify();
    }

    /// The form's role and what's wrong with it.
    fn form_role(form: &Form, cx: &gpui::App) -> (NewRole, Problems) {
        described(
            form.name.read(cx).text(),
            form.password.read(cx).text(),
            form.until.read(cx).text(),
            form.limit.read(cx).text(),
            form.timeout.read(cx).text(),
            (form.login, form.read_only, form.group.as_deref()),
        )
    }

    /// Fills the form (`SEQUELIZER_DEV_ADMIN_RUN=role:<name>[:<group>]`)
    /// and asks to create it.
    /// Fills the form from `name[:group]`, then asks to create the role
    /// or, with `copy`, presses Copy SQL for a ticket.
    pub(super) fn dev_new_role(
        &mut self,
        spec: &str,
        copy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.roles.got.ready().is_none() {
            return false;
        }
        if self.roles.form.is_none() {
            self.open_form(window, cx);
        }
        let (name, group) = spec
            .split_once(':')
            .map_or((spec, None), |(n, g)| (n, Some(g)));
        if let Some(form) = &mut self.roles.form {
            form.name.update(cx, |f, cx| f.set_text(name, cx));
            form.group = group.map(Into::into);
        }
        self.roles.view = super::roles::View::New;
        self.ask_reach(cx);
        let plan = self
            .roles
            .form
            .as_ref()
            .map(|form| plan_role(&Self::form_role(form, cx).0));
        match plan {
            Some(plan) if copy => {
                cx.write_to_clipboard(ClipboardItem::new_string(plan.for_ticket()));
            }
            Some(plan) => self.ask(Action::CreateRole(Box::new(plan)), window, cx),
            None => {}
        }
        true
    }

    /// What creating a role does, before it runs.
    pub(super) fn create_role_body(plan: &RolePlan, palette: &Palette) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(div().body().child(format!(
                "Creates {} in one transaction: if any statement fails, nothing is made. A role \
                 belongs to the whole server, so it can connect to any database that lets it.",
                plan.name()
            )))
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("The password, if given, is sent only as its SCRAM verifier. Kept in this Mac's audit log."),
            )
    }

    /// After a role is made: the list again, read afresh, and an empty form.
    pub(super) fn role_created(&mut self, cx: &mut Context<Self>) {
        self.roles.form = None;
        self.roles.view = super::roles::View::List;
        self.read_roles(cx);
    }

    pub(super) fn new_role_view(
        &self,
        roles: &Roles,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(form) = &self.roles.form else {
            return div().into_any_element();
        };
        let (role, problems) = Self::form_role(form, cx);
        // Until a name is typed, the SQL shows where it will go.
        let plan = if problems.unnamed {
            // Only while no name is typed: the role is kept for the reach line.
            plan_role(&NewRole {
                name: "new_role".into(),
                ..role.clone()
            })
        } else {
            plan_role(&role)
        };
        div()
            .flex()
            .items_start()
            .gap(px(S4))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Self::form_card(form, roles, &problems, palette, cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.plan_card(form, &role, &plan, &problems, palette, cx)),
            )
            .into_any_element()
    }

    fn form_card(
        form: &Form,
        roles: &Roles,
        problems: &Problems,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let sign_in = segmented(
            palette,
            "admin-newrole-login",
            [
                (true, "Signs in (a login)", None),
                (false, "A group (no sign-in)", None),
            ],
            form.login,
            cx,
            Self::pick_login,
        );
        let read_only = segmented(
            palette,
            "admin-newrole-readonly",
            [
                (true, "Read-only by default", None),
                (false, "Reads and writes", None),
            ],
            form.read_only,
            cx,
            Self::pick_read_only,
        );
        let off = (!form.login).then_some("Groups don't sign in: no password, no expiry.");
        card(palette)
            .p(px(S4))
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(div().body().semibold().child("New role"))
            .child(row("Name", form.name.clone().into_any_element(), problems.name.or(Some("Any name; it is quoted.")), problems.name.is_some(), palette))
            .child(row("Kind", sign_in.into_any_element(), None, false, palette))
            .child(
                div()
                    .when(!form.login, |d| d.opacity(0.5))
                    .flex()
                    .flex_col()
                    .gap(px(S3))
                    .child(row("Password", form.password.clone().into_any_element(), off.or(Some("Left empty, it can't sign in until someone sets one.")), false, palette))
                    .child(row("Password valid until", form.until.clone().into_any_element(), problems.until.or(off), problems.until.is_some(), palette)),
            )
            .child(row("Starts with the access of", Self::group_chips(form, roles, palette, cx).into_any_element(), Some(if roles.grantable.is_empty() {
                "This login holds no group it may grant, so the role starts with what every role may read."
            } else {
                "Only groups this login may grant are offered."
            }), false, palette))
            .child(row(
                "Limits",
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .child(div().w(px(64.)).child(form.limit.clone()))
                    .child(div().small().text_color(rgb(palette.muted)).child("connections at once ·"))
                    .child(div().w(px(64.)).child(form.timeout.clone()))
                    .child(div().small().text_color(rgb(palette.muted)).child("s per statement"))
                    .into_any_element(),
                problems.limits.or(Some("Empty means no limit.")),
                problems.limits.is_some(),
                palette,
            ))
            .child(row("Transactions", read_only.into_any_element(), None, false, palette))
    }

    fn group_chips(form: &Form, roles: &Roles, palette: &Palette, cx: &Context<Self>) -> Div {
        let chip = |id: String, words: String, on: bool, pick: Option<Box<str>>| {
            let named = pick.is_some();
            div()
                .id(gpui::SharedString::from(id))
                .px(px(S2))
                .py(px(2.))
                .rounded(px(RADIUS))
                .border_1()
                .cursor_pointer()
                .when(named, crate::theme::ty::Type::mono)
                .small()
                .border_color(rgb(if on { palette.accent } else { palette.border }))
                .text_color(rgb(if on {
                    palette.accent
                } else {
                    palette.work_text
                }))
                .when(on, crate::theme::ty::Type::semibold)
                .child(words)
                .on_click(cx.listener(move |view, _, _, cx| {
                    // The handler runs on every click; each pick owns its name.
                    view.pick_group(pick.clone(), cx);
                }))
        };
        div()
            .flex()
            .flex_wrap()
            .gap(px(S2))
            .child(chip(
                "admin-group-none".to_owned(),
                "nothing more".to_owned(),
                form.group.is_none(),
                None,
            ))
            .children(roles.grantable.iter().map(|g| {
                chip(
                    format!("admin-group-{g}"),
                    g.to_string(),
                    form.group.as_deref() == Some(&**g),
                    // The click handler outlives this frame's borrow of
                    // the roles, so it keeps its own copy of the name.
                    Some(Box::clone(g)),
                )
            }))
    }

    fn plan_card(
        &self,
        form: &Form,
        role: &NewRole,
        plan: &RolePlan,
        problems: &Problems,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let may = self
            .access
            .as_ref()
            .and_then(|a| a.area(AreaKey::Roles))
            .is_none_or(|area| area.level == Level::Full);
        let needs = self
            .access
            .as_ref()
            .and_then(|a| a.area(AreaKey::Roles))
            .and_then(|area| area.needs.as_deref());
        card(palette)
            .debug_selector(|| "admin-newrole-sql".to_owned())
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(S4))
                    .py(px(S3))
                    .flex()
                    .justify_between()
                    .child(div().body().semibold().child("What will run"))
                    .child(
                        div()
                            .small()
                            .text_color(rgb(palette.muted))
                            .child("nothing runs until you press Create"),
                    ),
            )
            .child(
                div()
                    .px(px(S4))
                    .py(px(S3))
                    .bg(rgb(palette.stripe))
                    .mono()
                    .small()
                    .when(problems.unnamed, |d| d.opacity(0.5))
                    .child(plan.shown()),
            )
            .child(
                div()
                    .px(px(S4))
                    .py(px(S3))
                    .body()
                    .child(reach_words(role, form.reach.as_ref())),
            )
            .child(Self::plan_buttons(
                plan,
                problems.any(),
                (may, needs),
                (!may)
                    .then(|| self.reconnect_button("admin-newrole-sibling", palette, cx))
                    .flatten(),
                palette,
                cx,
            ))
            .child(
                div()
                    .px(px(S4))
                    .pb(px(S3))
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(
                        "The copied SQL carries the password's SCRAM verifier, not the password: \
                         whoever runs it sets the password without seeing it.",
                    ),
            )
    }

    /// Create (for a login that may) and the SQL to hand on.
    fn plan_buttons(
        plan: &RolePlan,
        blocked: bool,
        (may, needs): (bool, Option<&str>),
        reconnect: Option<AnyElement>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let ticket = plan.for_ticket();
        // The button's handler outlives this frame's plan.
        let action = Action::CreateRole(Box::new(plan.clone()));
        div()
            .px(px(S4))
            .py(px(S3))
            .border_t_1()
            .border_color(rgb(palette.line))
            .flex()
            .items_center()
            .gap(px(S2))
            .when(may, |d| {
                d.child(
                    Button::new("admin-newrole-create", "Create role…")
                        .kind(Kind::Primary)
                        .small()
                        .disabled(blocked)
                        .render(palette)
                        .on_click(cx.listener(move |view, _, window, cx| {
                            // Each press asks with its own action.
                            view.ask(action.clone(), window, cx);
                        })),
                )
            })
            .child(
                Button::new("admin-newrole-copy", "Copy SQL for a ticket")
                    .kind(Kind::Secondary)
                    .small()
                    .disabled(blocked)
                    .render(palette)
                    .on_click(move |_, _, cx| {
                        // The clipboard takes an owned string, on every press.
                        cx.write_to_clipboard(ClipboardItem::new_string(ticket.clone()));
                    }),
            )
            .children(reconnect)
            .when(!may, |d| {
                d.flex_wrap()
                    .child(div().w_full().small().text_color(rgb(palette.muted)).child(
                        match needs {
                            Some(needs) => {
                                format!("Creating roles takes CREATEROLE: {needs}")
                            }
                            None => "Creating roles takes CREATEROLE.".to_owned(),
                        },
                    ))
            })
    }
}

/// A labelled field, with a hint or a problem under it on a line that is
/// always there, so nothing moves when one appears.
fn row(
    label: &'static str,
    control: AnyElement,
    under: Option<&'static str>,
    problem: bool,
    palette: &Palette,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(S1))
        .child(div().small().text_color(rgb(palette.muted)).child(label))
        .child(control)
        .child(
            div()
                .h(px(16.))
                .small()
                .text_color(rgb(if problem {
                    palette.danger
                } else {
                    palette.muted
                }))
                .child(under.unwrap_or("")),
        )
}

/// What the new role will read: the chosen group's reach, or `PUBLIC`'s.
fn reach_words(role: &NewRole, reach: Option<&(Option<Box<str>>, Reach)>) -> String {
    let Some((group, reach)) = reach.filter(|(g, _)| g.as_deref() == role.member_of.as_deref())
    else {
        return "Working out what it will be able to read…".to_owned();
    };
    let tables = units::count(reach.tables, "table", "tables");
    let personal = units::count(reach.personal, "personal column", "personal columns");
    match group {
        Some(group) => {
            format!("It will be able to read {tables} and {personal}: the same as {group}.")
        }
        None => format!(
            "It will read what every role may: {tables} and {personal}, until it is given more."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_form_becomes_a_role_or_says_what_is_wrong() {
        let (role, problems) = described(
            " maria ",
            "pw",
            "2027-03-08",
            "5",
            "",
            (true, true, Some("readonly_base")),
        );
        assert!(!problems.any());
        assert_eq!(&*role.name, "maria");
        assert_eq!(role.connection_limit, Some(5));
        assert_eq!(role.statement_timeout_s, None);
        assert_eq!(role.member_of.as_deref(), Some("readonly_base"));
        let (_, problems) = described("", "", "", "", "", (true, false, None));
        assert!(problems.unnamed && problems.name.is_none() && problems.any());
        let (_, problems) = described("pg_x", "", "8 March", "five", "60", (true, false, None));
        assert!(problems.name.is_some() && problems.until.is_some() && problems.limits.is_some());
        // A group's expiry isn't checked: it isn't used.
        let (_, problems) = described("readers", "", "soon", "", "", (false, false, None));
        assert!(!problems.any());
    }

    #[test]
    fn what_it_will_read_is_said_for_the_group_chosen() {
        let role = NewRole {
            member_of: Some("analyst".into()),
            ..NewRole::default()
        };
        let reach = Reach {
            tables: 61,
            personal: 0,
        };
        assert_eq!(
            reach_words(&role, Some(&(Some("analyst".into()), reach))),
            "It will be able to read 61 tables and 0 personal columns: the same as analyst."
        );
        assert_eq!(
            reach_words(&role, Some(&(None, reach))),
            "Working out what it will be able to read…"
        );
    }
}
