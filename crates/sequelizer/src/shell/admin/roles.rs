//! Roles and access (the `8a Roles` board): the roles and what they are
//! members of, who can read a table's columns and through which role,
//! row security and the rows a role sees, and a new role (`newrole.rs`).
//!
//! Read when the page opens and after a change, never on a clock: roles
//! change by hand. Every login may read all of it; a login without
//! CREATEROLE gets the new role's SQL to hand on instead of Create.

use std::fmt::Write as _;

use gpui::{
    AnyElement, Context, Div, Entity, IntoElement, ParentElement, SharedString, Styled,
    Subscription, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::roles::{Flag, Role, Roles, RowSecurity, SecuredTable, Who};

use super::sessions::note_card;
use super::{AdminEvent, AdminView, Got, got};
use crate::field::{FieldEvent, TextField};
use crate::shell::table::card;
use crate::theme::Palette;
use crate::theme::size::{RADIUS, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind, segmented};
use crate::units;

/// At most this many columns across Who can see…; the rest are counted.
const COLUMNS_SHOWN: usize = 14;

/// The page's four views, as the board's tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum View {
    #[default]
    List,
    Who,
    New,
    Rls,
}

impl View {
    /// `SEQUELIZER_DEV_ADMIN`'s value for each view.
    pub(super) fn from_dev(value: Option<&str>) -> Option<Self> {
        match value {
            Some("roles") => Some(Self::List),
            Some("who") => Some(Self::Who),
            Some("newrole") => Some(Self::New),
            Some("rls") => Some(Self::Rls),
            _ => None,
        }
    }
}

/// A count of the rows a role sees, asked for on Row security.
struct Count {
    role: Box<str>,
    schema: Box<str>,
    table: Box<str>,
    /// `None` while counting.
    got: Option<Result<u64, Box<str>>>,
}

/// Everything Roles and access keeps.
pub(super) struct RolesPage {
    pub(super) view: View,
    pub(super) got: Got<Roles>,
    rls: Got<RowSecurity>,
    who: Got<Option<Who>>,
    /// The table Who can see… was asked about.
    asked: Option<(Box<str>, Box<str>)>,
    table: Option<(Entity<TextField>, Subscription)>,
    counts: Vec<Count>,
    pub(super) form: Option<super::newrole::Form>,
    reading: Option<Task<()>>,
    asking: Option<Task<()>>,
    /// `SEQUELIZER_DEV_ADMIN_TABLE`, waiting for the roles to be read.
    pub(super) dev_table: Option<String>,
}

impl Default for RolesPage {
    fn default() -> Self {
        Self {
            view: View::from_dev(std::env::var("SEQUELIZER_DEV_ADMIN").ok().as_deref())
                .unwrap_or_default(),
            got: Got::Nothing,
            rls: Got::Nothing,
            who: Got::Nothing,
            asked: None,
            table: None,
            counts: Vec::new(),
            form: None,
            reading: None,
            asking: None,
            dev_table: std::env::var("SEQUELIZER_DEV_ADMIN_TABLE").ok(),
        }
    }
}

impl AdminView {
    /// Reads the roles and row security (once, or again after a change).
    pub(super) fn read_roles(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self.connection() else {
            return;
        };
        let roles = connection.roles();
        let rls = connection.row_security();
        self.roles.reading = Some(cx.spawn(async move |view, cx| {
            let (roles, rls) = (roles.await, rls.await);
            view.update(cx, |view, cx| {
                let now = std::time::SystemTime::now();
                view.roles.got = got(roles, now);
                view.roles.rls = got(rls, now);
                view.roles.reading = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Whether Roles and access still has something to read.
    pub(super) const fn roles_unread(&self) -> bool {
        matches!(self.roles.got, Got::Nothing) && self.roles.reading.is_none()
    }

    fn pick_view(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        self.roles.view = view;
        if view == View::New && self.roles.form.is_none() {
            self.open_form(window, cx);
        }
        if view == View::Who && self.roles.table.is_none() {
            self.open_table_field(window, cx);
        }
        cx.notify();
    }

    /// Makes the views' fields once there is a window to focus them in.
    pub(super) fn ready_roles_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.roles.view {
            View::New if self.roles.form.is_none() => self.open_form(window, cx),
            View::Who if self.roles.table.is_none() => self.open_table_field(window, cx),
            View::List | View::Rls | View::New | View::Who => {}
        }
        if let Some(spec) = self.roles.dev_table.take() {
            if self.roles.got.ready().is_some() {
                if let Some((schema, table)) = split_table(&spec) {
                    self.ask_who(schema.into(), table.into(), cx);
                }
            } else {
                self.roles.dev_table = Some(spec);
            }
        }
    }

    fn open_table_field(&mut self, window: &Window, cx: &mut Context<Self>) {
        let appearance = self.appearance;
        let field = cx.new(|cx| {
            TextField::new("", cx)
                .mono()
                .with_placeholder("schema.table, then return")
                .with_appearance(appearance)
        });
        let events = cx.subscribe_in(&field, window, |view, field, event, _, cx| {
            if *event == FieldEvent::Submit {
                let text = field.read(cx).text().to_owned();
                if let Some((schema, table)) = split_table(&text) {
                    view.ask_who(schema.into(), table.into(), cx);
                }
            }
        });
        self.roles.table = Some((field, events));
    }

    /// Asks who can read `schema.table`.
    fn ask_who(&mut self, schema: Box<str>, table: Box<str>, cx: &mut Context<Self>) {
        // Kept to say which table the answer is about.
        let asked = (Box::clone(&schema), Box::clone(&table));
        let Some(reading) = self
            .connection()
            .map(|connection| connection.who_can_see(schema, table))
        else {
            return;
        };
        self.roles.view = View::Who;
        self.roles.asked = Some(asked);
        self.roles.who = Got::Nothing;
        self.roles.asking = Some(cx.spawn(async move |view, cx| {
            let who = reading.await;
            view.update(cx, |view, cx| {
                view.roles.who = got(who, std::time::SystemTime::now());
                view.roles.asking = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Counts the rows `role` sees of a table, as that role, read-only and
    /// rolled back; kept in the audit log, since it runs as another role.
    pub(super) fn count_as(
        &mut self,
        role: &str,
        schema: &str,
        table: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(counting) = self
            .connection()
            .map(|connection| connection.count_as(role.into(), schema.into(), table.into()))
        else {
            return;
        };
        self.roles
            .counts
            .retain(|c| !(&*c.role == role && &*c.schema == schema && &*c.table == table));
        self.roles.counts.push(Count {
            role: role.into(),
            schema: schema.into(),
            table: table.into(),
            got: None,
        });
        let sql: Box<str> = count_sql(role, schema, table).into();
        let key = (
            Box::<str>::from(role),
            Box::<str>::from(schema),
            Box::<str>::from(table),
        );
        cx.spawn(async move |view, cx| {
            let result = counting.await;
            view.update(cx, |view, cx| {
                cx.emit(AdminEvent::Audit {
                    sql,
                    outcome: match &result {
                        Ok(n) => format!("ok: {n} rows").into(),
                        Err(error) => format!("error: {error}").into(),
                    },
                });
                if let Some(count) = view
                    .roles
                    .counts
                    .iter_mut()
                    .find(|c| c.role == key.0 && c.schema == key.1 && c.table == key.2)
                {
                    count.got = Some(result.map_err(|e| count_error(&e)));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// `SEQUELIZER_DEV_ADMIN_RUN=count:<role>`: counts the first secured
    /// table one of whose policies names the role, once row security is
    /// read.
    pub(super) fn dev_count(&mut self, role: &str, cx: &mut Context<Self>) -> bool {
        let Some(rls) = self.roles.rls.ready() else {
            return false;
        };
        let table = rls.tables.iter().find(|t| {
            t.policies
                .iter()
                .any(|p| p.roles.iter().any(|r| &**r == role))
        });
        // Copied out of the read, which the count's state sits beside.
        let found = table.map(|t| (t.schema.to_string(), t.table.to_string()));
        if let Some((schema, table)) = found {
            self.roles.view = View::Rls;
            self.count_as(role, &schema, &table, cx);
        }
        true
    }

    /// Presses "Draft a narrower grant" once Who can see… has answered.
    pub(super) fn dev_draft(&self, cx: &mut Context<Self>) -> bool {
        let Got::Ready(found, _) = &self.roles.who else {
            return false;
        };
        if let Some(who) = &**found
            && let Some(sql) = draft_grant(who, &who.reading_personal())
        {
            cx.emit(AdminEvent::OpenSql(sql.into()));
        }
        true
    }

    pub(super) fn roles_page(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        if self.connection().is_none() {
            return self.signed_in_card(palette, cx);
        }
        let roles = match &self.roles.got {
            Got::Ready(roles, _) => roles,
            Got::Failed(message) => {
                return note_card(
                    "Roles couldn't be read",
                    message.to_string(),
                    palette.danger,
                    palette,
                );
            }
            Got::Nothing => return div().into_any_element(),
        };
        let body = match self.roles.view {
            View::List => self.list_card(roles, palette),
            View::Who => self.who_view(roles, palette, cx),
            View::New => self.new_role_view(roles, palette, cx),
            View::Rls => self.rls_view(palette, cx),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(self.roles_bar(roles, palette, cx))
            .child(body)
            .child(
                div()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(sequelizer_pg::roles::SOURCES),
            )
            .into_any_element()
    }

    fn roles_bar(&self, roles: &Roles, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(S3))
            .child(segmented(
                palette,
                "admin-roles-view",
                [
                    (View::List, "Roles", None),
                    (View::Who, "Who can see…", None),
                    (View::New, "New role", None),
                    (View::Rls, "Row security", None),
                ],
                self.roles.view,
                cx,
                Self::pick_view,
            ))
            .child(
                div()
                    .flex_1()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(format!(
                        "{} · roles belong to the whole server, not one database",
                        units::count(
                            u64::try_from(roles.roles.len()).unwrap_or(0),
                            "role",
                            "roles"
                        )
                    )),
            )
            .child(
                Button::new("admin-roles-read", "Read again")
                    .kind(Kind::Quiet)
                    .small()
                    .disabled(self.roles.reading.is_some())
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| view.read_roles(cx))),
            )
    }

    fn list_card(&self, roles: &Roles, palette: &Palette) -> AnyElement {
        let me = self.login();
        let head = div()
            .px(px(S4))
            .py(px(S2))
            .flex()
            .gap(px(S3))
            .bg(rgb(palette.stripe))
            .small()
            .semibold()
            .text_color(rgb(palette.muted))
            .child(div().w(px(ROLE)).child("Role"))
            .child(div().w(px(LOGIN)).child("Signs in"))
            .child(div().w(px(MEMBER)).child("Member of"))
            .child(div().flex_1().child("What it is"))
            .child(div().w(px(FLAGS)).child("Worth knowing"));
        card(palette)
            .debug_selector(|| "admin-roles".to_owned())
            .flex()
            .flex_col()
            .child(head)
            .children(
                roles
                    .roles
                    .iter()
                    .map(|role| role_row(role, me == Some(&*role.name), palette)),
            )
            .child(
                div()
                    .px(px(S4))
                    .py(px(S2))
                    .border_t_1()
                    .border_color(rgb(palette.line))
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(format!(
                        "Groups are the roles that don't sign in. {} built-in pg_* roles aren't \
                         listed; they show where a role is a member of one.",
                        roles.builtin
                    )),
            )
            .into_any_element()
    }

    fn who_view(&self, roles: &Roles, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let picker = div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(div().body().semibold().child("Who can read"))
                    .children(
                        self.roles
                            .table
                            .as_ref()
                            // An entity handle is a cheap reference.
                            .map(|(field, _)| div().w(px(320.)).child(field.clone())),
                    ),
            )
            .child(personal_chips(roles, palette, cx));
        let answer = match (&self.roles.who, &self.roles.asked) {
            (_, None) => div()
                .body()
                .text_color(rgb(palette.muted))
                .child(
                    "Pick a table to see, column by column, which logins can read it and \
                     through which role.",
                )
                .into_any_element(),
            (Got::Nothing, Some(_)) => div().into_any_element(),
            (Got::Failed(message), Some(_)) => note_card(
                "Couldn't read who can see it",
                message.to_string(),
                palette.danger,
                palette,
            ),
            (Got::Ready(found, _), Some((schema, table))) => match (**found).as_ref() {
                None => note_card(
                    "No such table",
                    format!("There is no table or view {schema}.{table} in this database."),
                    palette.warning,
                    palette,
                ),
                Some(who) => Self::who_answer(who, palette, cx),
            },
        };
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(picker)
            .child(answer)
            .into_any_element()
    }

    fn who_answer(who: &Who, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let name = format!("{}.{}", who.schema, who.table);
        let personal = who.columns.iter().filter(|(_, p)| *p).count();
        let readers = who.reading_personal();
        let verdict = verdict(who, &name, personal, &readers);
        let draft = draft_grant(who, &readers);
        let headline = div()
            .p(px(S4))
            .flex()
            .items_center()
            .gap(px(S3))
            .border_l_4()
            .border_color(rgb(if readers.is_empty() {
                palette.ok
            } else {
                palette.danger
            }))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(div().body().semibold().child(verdict.0))
                    .child(div().body().text_color(rgb(palette.muted)).child(verdict.1)),
            )
            .children(draft.map(|sql| {
                Button::new("admin-who-draft", "Draft a narrower grant")
                    .kind(Kind::Secondary)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(AdminEvent::OpenSql(sql.as_str().into()));
                    }))
            }));
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(card(palette).child(headline))
            .child(who_matrix(who, palette))
            .children(who.row_security.then(|| {
                div().body().text_color(rgb(palette.muted)).child(format!(
                    "Row security is on for {name}: these are the columns each login reads; \
                         which rows, Row security shows."
                ))
            }))
            .into_any_element()
    }

    fn rls_view(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let rls = match &self.roles.rls {
            Got::Ready(rls, _) => rls,
            Got::Failed(message) => {
                return note_card(
                    "Row security couldn't be read",
                    message.to_string(),
                    palette.danger,
                    palette,
                );
            }
            Got::Nothing => return div().into_any_element(),
        };
        if rls.tables.is_empty() {
            return note_card(
                "No table has row security on",
                "Grants alone decide who reads what: Who can see… shows them.".to_owned(),
                palette.ok,
                palette,
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .children(
                rls.tables
                    .iter()
                    .map(|table| self.secured_card(table, rls, palette, cx)),
            )
            .into_any_element()
    }

    fn secured_card(
        &self,
        table: &SecuredTable,
        rls: &RowSecurity,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let head = div()
            .px(px(S4))
            .py(px(S3))
            .flex()
            .items_center()
            .gap(px(S3))
            .child(
                div()
                    .flex_1()
                    .mono()
                    .semibold()
                    .child(format!("{}.{}", table.schema, table.table)),
            )
            .child(
                div()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(if table.forced {
                        "row security on, the owner included"
                    } else {
                        "row security on"
                    }),
            );
        let policies = div()
            .flex()
            .flex_col()
            .child(policy_head(palette))
            .children(table.policies.iter().map(|p| policy_row(p, palette)))
            .when(table.policies.is_empty(), |d| {
                d.child(
                    div()
                        .px(px(S4))
                        .py(px(S2))
                        .border_t_1()
                        .border_color(rgb(palette.line))
                        .body()
                        .text_color(rgb(palette.danger))
                        .child("No policy: every role but those below sees no row at all."),
                )
            });
        card(palette)
            .flex()
            .flex_col()
            .child(head)
            .child(policies)
            .child(self.counts_row(table, rls, palette, cx))
            .child(
                div()
                    .px(px(S4))
                    .py(px(S3))
                    .border_t_1()
                    .border_color(rgb(palette.line))
                    .body()
                    .text_color(rgb(palette.muted))
                    .child(bypass_words(table, rls)),
            )
    }

    /// The policy roles this login may count as, each a button, and
    /// what each count found.
    fn counts_row(
        &self,
        table: &SecuredTable,
        rls: &RowSecurity,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let mut roles: Vec<&str> = table
            .policies
            .iter()
            .flat_map(|p| p.roles.iter().map(|r| &**r))
            .filter(|r| rls.settable.iter().any(|s| &**s == *r))
            .collect();
        roles.sort_unstable();
        roles.dedup();
        let row = div()
            .px(px(S4))
            .py(px(S3))
            .border_t_1()
            .border_color(rgb(palette.line))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(S2));
        if roles.is_empty() {
            return row.child(div().small().text_color(rgb(palette.muted)).child(
                "Counting rows as a policy's role needs membership of it; this login has none.",
            ));
        }
        row.child(
            div()
                .small()
                .text_color(rgb(palette.muted))
                .child("Rows each sees, counted as it (read-only, rolled back, 10 s at most):"),
        )
        .children(roles.into_iter().map(|role| {
            let count =
                self.roles.counts.iter().find(|c| {
                    &*c.role == role && c.schema == table.schema && c.table == table.table
                });
            let words = count_words(role, count.and_then(|c| c.got.as_ref()), table.rows);
            // Owned by the Count button's handler, which outlives this frame.
            let (role, schema, name): (Box<str>, Box<str>, Box<str>) = (
                role.into(),
                Box::clone(&table.schema),
                Box::clone(&table.table),
            );
            Button::new(
                SharedString::from(format!("admin-count-{schema}.{name}-{role}")),
                words,
            )
            .kind(Kind::Quiet)
            .small()
            .disabled(count.is_some_and(|c| c.got.is_none()))
            .render(palette)
            .on_click(cx.listener(move |view, _, _, cx| {
                view.count_as(&role, &schema, &name, cx);
            }))
        }))
    }
}

const ROLE: f32 = 190.;
const LOGIN: f32 = 70.;
const MEMBER: f32 = 220.;
const FLAGS: f32 = 230.;

fn role_row(role: &Role, me: bool, palette: &Palette) -> Div {
    div()
        .px(px(S4))
        .py(px(S2))
        .flex()
        .items_center()
        .gap(px(S3))
        .border_t_1()
        .border_color(rgb(palette.line))
        .when(me, |d| d.bg(rgb(palette.hover)))
        .child(
            div()
                .w(px(ROLE))
                .flex_none()
                .mono()
                .truncate()
                .child(role.name.to_string()),
        )
        .child(
            div()
                .w(px(LOGIN))
                .flex_none()
                .text_color(rgb(if role.login {
                    palette.work_text
                } else {
                    palette.muted
                }))
                .child(if role.login { "yes" } else { "—" }),
        )
        .child(
            div()
                .w(px(MEMBER))
                .flex_none()
                .mono()
                .small()
                .truncate()
                .text_color(rgb(palette.muted))
                .child(if role.member_of.is_empty() {
                    "—".to_owned()
                } else {
                    role.member_of.join(", ")
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(palette.muted))
                .child(if me {
                    format!("{} · Admin signed in as it", role.about())
                } else {
                    role.about()
                }),
        )
        .child(
            div()
                .w(px(FLAGS))
                .flex_none()
                .flex()
                .flex_wrap()
                .gap(px(S1))
                .children(
                    role.flags()
                        .into_iter()
                        .map(|flag| flag_chip(flag, palette)),
                ),
        )
}

fn flag_chip(flag: Flag, palette: &Palette) -> Div {
    let (words, ink) = match flag {
        Flag::Superuser => ("superuser".to_owned(), palette.danger),
        Flag::BypassesRowSecurity => ("bypasses row security".to_owned(), palette.warning),
        Flag::CreatesRoles => ("creates roles".to_owned(), palette.muted),
        Flag::Personal(n) => (
            units::count(u64::from(n), "personal column", "personal columns"),
            palette.warning,
        ),
    };
    div()
        .px(px(S2))
        .rounded(px(RADIUS))
        .bg(rgb(palette.chip))
        .small()
        .text_color(rgb(ink))
        .child(words)
}

/// The tables with personal columns, to pick from.
fn personal_chips(roles: &Roles, palette: &Palette, cx: &Context<AdminView>) -> Div {
    let row = div().flex().flex_wrap().items_center().gap(px(S2));
    if roles.personal_tables.is_empty() {
        return row.child(div().small().text_color(rgb(palette.muted)).child(
            "No column is commented [pii], so no table is marked as holding personal data. \
             Type any table's name.",
        ));
    }
    row.child(
        div()
            .small()
            .text_color(rgb(palette.muted))
            .child("Tables with personal columns:"),
    )
    .children(roles.personal_tables.iter().map(|t| {
        // Owned by the button's handler, which outlives this frame.
        let (schema, table) = (Box::clone(&t.schema), Box::clone(&t.table));
        Button::new(
            SharedString::from(format!("admin-who-{}.{}", t.schema, t.table)),
            format!("{}.{} · {}", t.schema, t.table, t.columns),
        )
        .kind(Kind::Quiet)
        .small()
        .render(palette)
        .on_click(cx.listener(move |view, _, _, cx| {
            // Each click asks with its own copy.
            view.ask_who(Box::clone(&schema), Box::clone(&table), cx);
        }))
    }))
}

/// What the answer comes to, in a sentence and its reason.
fn verdict(
    who: &Who,
    name: &str,
    personal: usize,
    readers: &[&sequelizer_engine::roles::WhoLogin],
) -> (String, String) {
    let reading = who
        .logins
        .iter()
        .filter(|w| w.can.iter().any(|c| *c))
        .count();
    if personal == 0 {
        return (
            format!(
                "{} can read {name}.",
                units::count(u64::try_from(reading).unwrap_or(0), "login", "logins")
            ),
            "None of its columns is commented [pii], so none counts as personal.".to_owned(),
        );
    }
    if readers.is_empty() {
        return (
            format!("No login reads every personal column of {name}."),
            format!(
                "{} can read some of it; the grid shows which columns.",
                units::count(u64::try_from(reading).unwrap_or(0), "login", "logins")
            ),
        );
    }
    let names: Vec<&str> = readers.iter().map(|w| &*w.login).collect();
    let mut via: Vec<&str> = readers
        .iter()
        .flat_map(|w| w.personal_via.iter().map(|v| &**v))
        .collect();
    via.sort_unstable();
    via.dedup();
    (
        format!(
            "{} can read every personal column of {name}: {}.",
            units::count(u64::try_from(readers.len()).unwrap_or(0), "login", "logins"),
            names.join(", ")
        ),
        format!("Through {}.", via.join(", ")),
    )
}

/// SQL a person may run to give the roles that hand out personal columns
/// only the others: drafted into a query tab, never run from Admin.
fn draft_grant(who: &Who, readers: &[&sequelizer_engine::roles::WhoLogin]) -> Option<String> {
    let mut roles: Vec<&str> = readers
        .iter()
        .flat_map(|w| w.personal_via.iter().map(|v| &**v))
        .filter(|v| {
            *v != "superuser"
                && *v != "PUBLIC"
                && *v != "pg_read_all_data"
                && !v.starts_with("owner ")
        })
        .collect();
    roles.sort_unstable();
    roles.dedup();
    if roles.is_empty() {
        return None;
    }
    let table = format!(
        "{}.{}",
        sequelizer_pg::ddl::name(&who.schema),
        sequelizer_pg::ddl::name(&who.table)
    );
    let keep: Vec<String> = who
        .columns
        .iter()
        .filter(|(_, personal)| !personal)
        .map(|(c, _)| sequelizer_pg::ddl::name(c))
        .collect();
    let body = roles.iter().fold(String::new(), |mut sql, role| {
        let role = sequelizer_pg::ddl::name(role);
        // Writing to a String can't fail.
        writeln!(sql, "REVOKE SELECT ON {table} FROM {role};").ok();
        if !keep.is_empty() {
            writeln!(
                sql,
                "GRANT SELECT ({}) ON {table} TO {role};",
                keep.join(", ")
            )
            .ok();
        }
        sql
    });
    Some(format!(
        "-- Drafted by Admin › Who can see: the roles below keep every column but the \
         personal ones.\n-- Check who else uses these roles before running it.\nBEGIN;\n{body}COMMIT;\n"
    ))
}

fn who_matrix(who: &Who, palette: &Palette) -> Div {
    let shown = who.columns.len().min(COLUMNS_SHOWN);
    let (reading, blind): (Vec<_>, Vec<_>) =
        who.logins.iter().partition(|w| w.can.iter().any(|c| *c));
    let more = who.columns.len() - shown;
    let note = |text: String| {
        div()
            .px(px(S4))
            .py(px(S2))
            .border_t_1()
            .border_color(rgb(palette.line))
            .small()
            .text_color(rgb(palette.muted))
            .child(text)
    };
    card(palette)
        .debug_selector(|| "admin-who".to_owned())
        .flex()
        .flex_col()
        .child(who_head(who, shown, palette))
        .children(reading.into_iter().map(|w| who_row(w, who, shown, palette)))
        .when(!blind.is_empty(), |d| {
            let names: Vec<&str> = blind.iter().map(|w| &*w.login).collect();
            d.child(note(format!(
                "{} can read no column: {}.",
                units::count(u64::try_from(names.len()).unwrap_or(0), "login", "logins"),
                names.join(", ")
            )))
        })
        .child(note(
            "Columns in red are personal (commented [pii]); a red tick is a login that reads one."
                .to_owned(),
        ))
        .when(more > 0, |d| {
            d.child(note(format!(
                "The first {shown} columns are shown; {more} more aren't."
            )))
        })
}

/// One cell of the grid: personal columns a login reads are red.
fn who_cell(text: SharedString, personal: bool, on: bool, palette: &Palette) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .mono()
        .small()
        .text_color(rgb(match (on, personal) {
            (true, true) => palette.danger,
            (true, false) => palette.work_text,
            (false, _) => palette.muted,
        }))
        .child(text)
}

fn who_head(who: &Who, shown: usize, palette: &Palette) -> Div {
    div()
        .px(px(S4))
        .py(px(S2))
        .flex()
        .gap(px(S2))
        .bg(rgb(palette.stripe))
        .child(
            div()
                .w(px(WHO))
                .flex_none()
                .small()
                .semibold()
                .text_color(rgb(palette.muted))
                .child("Login"),
        )
        .children(who.columns.iter().take(shown).map(|(name, personal)| {
            who_cell(name.to_string().into(), *personal, *personal, palette)
        }))
}

fn who_row(
    w: &sequelizer_engine::roles::WhoLogin,
    who: &Who,
    shown: usize,
    palette: &Palette,
) -> Div {
    div()
        .px(px(S4))
        .py(px(S2))
        .flex()
        .items_center()
        .gap(px(S2))
        .border_t_1()
        .border_color(rgb(palette.line))
        .child(
            div()
                .w(px(WHO))
                .flex_none()
                .flex()
                .flex_col()
                .child(div().mono().truncate().child(w.login.to_string()))
                .child(
                    div()
                        .small()
                        .truncate()
                        .text_color(rgb(palette.muted))
                        .child(format!("via {}", w.via.join(", "))),
                ),
        )
        .children(
            who.columns
                .iter()
                .take(shown)
                .enumerate()
                .map(|(i, (_, personal))| {
                    let on = w.can.get(i).copied().unwrap_or(false);
                    if on {
                        let ink = if *personal {
                            palette.danger
                        } else {
                            palette.work_text
                        };
                        div().flex_1().min_w_0().child(crate::ui::icon(
                            crate::assets::Icon::Check,
                            12.,
                            ink,
                        ))
                    } else {
                        who_cell("—".into(), *personal, on, palette)
                    }
                }),
        )
}

const WHO: f32 = 190.;

fn policy_head(palette: &Palette) -> Div {
    div()
        .px(px(S4))
        .py(px(S2))
        .flex()
        .gap(px(S3))
        .bg(rgb(palette.stripe))
        .small()
        .semibold()
        .text_color(rgb(palette.muted))
        .child(div().w(px(200.)).child("Policy"))
        .child(div().w(px(70.)).child("For"))
        .child(div().w(px(160.)).child("Roles"))
        .child(div().flex_1().child("Rows visible when"))
}

fn policy_row(policy: &sequelizer_engine::roles::Policy, palette: &Palette) -> Div {
    let when = match (&policy.using, &policy.check) {
        (Some(using), Some(check)) if using != check => {
            format!("{using} · written rows must pass {check}")
        }
        (Some(using), _) => using.to_string(),
        (None, Some(check)) => format!("written rows must pass {check}"),
        (None, None) => "always".to_owned(),
    };
    div()
        .px(px(S4))
        .py(px(S2))
        .flex()
        .items_center()
        .gap(px(S3))
        .border_t_1()
        .border_color(rgb(palette.line))
        .child(
            div()
                .w(px(200.))
                .flex_none()
                .flex()
                .flex_col()
                .child(div().mono().truncate().child(policy.name.to_string()))
                .children((!policy.permissive).then(|| {
                    div()
                        .small()
                        .text_color(rgb(palette.warning))
                        .child("restrictive: takes rows away")
                })),
        )
        .child(
            div()
                .w(px(70.))
                .flex_none()
                .child(policy.command.to_string()),
        )
        .child(
            div()
                .w(px(160.))
                .flex_none()
                .mono()
                .small()
                .truncate()
                .child(policy.roles.join(", ")),
        )
        .child(div().flex_1().min_w_0().mono().small().child(when))
}

fn bypass_words(table: &SecuredTable, rls: &RowSecurity) -> String {
    let others: Vec<&str> = rls
        .bypass
        .iter()
        .map(|r| &**r)
        .filter(|r| *r != &*table.owner)
        .collect();
    let owner = if table.forced {
        format!("Its owner {} is held to the policies too", table.owner)
    } else {
        format!("Its owner {} sees every row", table.owner)
    };
    if others.is_empty() {
        format!("{owner}. Row security limits which rows; grants limit which columns.")
    } else {
        format!(
            "{owner}, and so do roles that bypass row security: {}. Row security limits which \
             rows; grants limit which columns.",
            others.join(", ")
        )
    }
}

fn count_words(role: &str, got: Option<&Result<u64, Box<str>>>, rows: Option<u64>) -> String {
    let of = rows.map_or_else(String::new, |n| format!(" of ~{}", units::grouped(n)));
    match got {
        None => format!("Count as {role}"),
        Some(Ok(n)) => format!("{role} sees {}{of} rows", units::grouped(*n)),
        Some(Err(why)) => format!("{role}: {why}"),
    }
}

fn count_error(error: &sequelizer_pg::Error) -> Box<str> {
    match error.sql_state() {
        Some("57014") => "took over 10 s, not counted".into(),
        Some("55P03") => "the table was locked, not counted".into(),
        Some("42501") => "not allowed to read it".into(),
        _ => error.to_string().into(),
    }
}

/// What a count runs, for the audit log.
fn count_sql(role: &str, schema: &str, table: &str) -> String {
    format!(
        "BEGIN READ ONLY; SET LOCAL ROLE {}; SELECT count(*) FROM {}.{}; ROLLBACK;",
        sequelizer_pg::ddl::name(role),
        sequelizer_pg::ddl::name(schema),
        sequelizer_pg::ddl::name(table)
    )
}

/// `schema.table`, or a bare table in `public`.
fn split_table(text: &str) -> Option<(&str, &str)> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    Some(text.split_once('.').unwrap_or(("public", text)))
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::roles::WhoLogin;

    use super::*;

    fn who() -> Who {
        Who {
            schema: "billing".into(),
            table: "cards".into(),
            columns: vec![
                ("id".into(), false),
                ("holder".into(), true),
                ("brand".into(), false),
            ],
            logins: vec![
                WhoLogin {
                    login: "support".into(),
                    can: vec![true, true, true],
                    via: vec!["pii_reader".into(), "readonly".into()],
                    personal_via: vec!["pii_reader".into()],
                },
                WhoLogin {
                    login: "postgres".into(),
                    can: vec![true, true, true],
                    via: vec!["superuser".into()],
                    personal_via: vec!["superuser".into()],
                },
                WhoLogin {
                    login: "analyst".into(),
                    can: vec![false, false, false],
                    via: vec![],
                    personal_via: vec![],
                },
            ],
            row_security: false,
        }
    }

    #[test]
    fn the_verdict_names_who_reads_personal_columns_and_through_what() {
        let who = who();
        let readers = who.reading_personal();
        let (head, why) = verdict(&who, "billing.cards", 1, &readers);
        assert_eq!(
            head,
            "2 logins can read every personal column of billing.cards: support, postgres."
        );
        assert_eq!(why, "Through pii_reader, superuser.");
    }

    #[test]
    fn the_drafted_grant_keeps_every_column_but_the_personal_ones() {
        let who = who();
        let sql = draft_grant(&who, &who.reading_personal()).unwrap();
        assert!(sql.contains("REVOKE SELECT ON billing.cards FROM pii_reader;\n"));
        assert!(sql.contains("GRANT SELECT (id, brand) ON billing.cards TO pii_reader;\n"));
        assert!(!sql.contains("superuser"), "{sql}");
        assert!(sql.contains("BEGIN;\n") && sql.ends_with("COMMIT;\n"));
    }

    #[test]
    fn a_count_and_a_table_name_read_plainly() {
        assert_eq!(count_words("pii", None, Some(2_900_000)), "Count as pii");
        assert_eq!(
            count_words("pii", Some(&Ok(1_100_000)), Some(2_900_000)),
            "pii sees 1,100,000 of ~2,900,000 rows"
        );
        assert_eq!(split_table(" billing.cards "), Some(("billing", "cards")));
        assert_eq!(split_table("orders"), Some(("public", "orders")));
        assert_eq!(split_table("  "), None);
        assert_eq!(
            count_sql("a b", "public", "t"),
            "BEGIN READ ONLY; SET LOCAL ROLE \"a b\"; SELECT count(*) FROM public.t; ROLLBACK;"
        );
    }
}
