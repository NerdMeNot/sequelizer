//! How a server is reached, on the form: straight, or through one thing on
//! the way. An SSH bastion's fields are the form's own; here are a proxy's,
//! and those of the programs that open a port to a database
//! (`sequelizer-net`'s `helper`).

use gpui::{
    App, Context, Div, Entity, InteractiveElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, px,
};
use sequelizer_engine::Engine;
use sequelizer_engine::cloud::Cloud;
use sequelizer_engine::told_by;
use sequelizer_engine::way::{Helper, Proxy, ProxyKind, Way, is_instance};

use super::form::{Form, plain, secret};
use super::form_view::{check_box, label, labeled, note, row};
use super::guess;
use crate::field::TextField;
use crate::theme::Palette;
use crate::theme::size::TIGHT;
use crate::theme::ty::Type as _;
use crate::ui::{segmented, segmented_with};

/// What is on the way, one at a time. What is typed of the others stays
/// while they aren't picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Via {
    Direct,
    Bastion,
    Proxy,
    Kubernetes,
    Ssm,
    CloudSql,
}

impl Via {
    pub(super) const fn of(way: Option<&Way>) -> Self {
        match way {
            None => Self::Direct,
            Some(Way::Bastion(_)) => Self::Bastion,
            Some(Way::Proxy(_)) => Self::Proxy,
            Some(Way::Helper(Helper::Kubernetes { .. })) => Self::Kubernetes,
            Some(Way::Helper(Helper::Ssm { .. })) => Self::Ssm,
            Some(Way::Helper(Helper::CloudSql { .. })) => Self::CloudSql,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Direct => "Directly",
            Self::Bastion => "SSH bastion",
            Self::Proxy => "Proxy",
            Self::Kubernetes => "Kubernetes",
            Self::Ssm => "AWS SSM",
            Self::CloudSql => "Cloud SQL",
        }
    }

    /// Those that reach a server of `engine`'s.
    fn reaching(engine: Engine) -> impl Iterator<Item = Self> {
        let google = Cloud::vouching_for(engine).contains(&Cloud::Google);
        [
            Self::Direct,
            Self::Bastion,
            Self::Proxy,
            Self::Kubernetes,
            Self::Ssm,
            Self::CloudSql,
        ]
        .into_iter()
        .filter(move |via| google || *via != Self::CloudSql)
    }

    /// Whether what is on the way encrypts all of it, so that the database
    /// needn't.
    pub(super) const fn encrypts(self) -> bool {
        matches!(self, Self::Kubernetes | Self::CloudSql)
    }

    /// What the host's field holds then, said beside its name.
    pub(super) const fn host_hint(self) -> &'static str {
        match self {
            Self::Direct | Self::Bastion => "or a socket’s path",
            Self::Proxy => "as the proxy sees it",
            Self::Kubernetes => "a service’s name, or pod/ and a pod’s",
            Self::Ssm => "as the instance sees it",
            Self::CloudSql => "project:region:instance",
        }
    }
}

pub(super) struct ThroughFields {
    kind: ProxyKind,
    host: Entity<TextField>,
    port: Entity<TextField>,
    user: Entity<TextField>,
    pub(super) password: Entity<TextField>,
    context: Entity<TextField>,
    namespace: Entity<TextField>,
    instance: Entity<TextField>,
    profile: Entity<TextField>,
    region: Entity<TextField>,
    private: bool,
}

fn typed(field: &Entity<TextField>, cx: &App) -> Option<Box<str>> {
    let text = field.read(cx).text().trim();
    (!text.is_empty()).then(|| text.into())
}

impl ThroughFields {
    pub(super) fn new(way: Option<&Way>, cx: &mut App) -> Self {
        let proxy = match way {
            Some(Way::Proxy(proxy)) => Some(proxy),
            _ => None,
        };
        let (context, namespace) = match way.and_then(Way::helper) {
            Some(Helper::Kubernetes { context, namespace }) => {
                (context.as_ref(), namespace.as_ref())
            }
            _ => (None, None),
        };
        let (instance, profile, region) = match way.and_then(Way::helper) {
            Some(Helper::Ssm {
                instance,
                profile,
                region,
            }) => (Some(instance), profile.as_ref(), region.as_ref()),
            _ => (None, None, None),
        };
        let password = secret(proxy.is_some_and(|proxy| proxy.user.is_some()), cx);
        let port = proxy.map_or_else(String::new, |proxy| proxy.port.to_string());
        let kind = proxy.map_or(ProxyKind::Socks, |proxy| proxy.kind);
        let mut text =
            |value: Option<&Box<str>>, hint| plain(value.map_or("", |value| &**value), hint, cx);
        Self {
            kind,
            host: text(proxy.map(|proxy| &proxy.host), ""),
            user: text(proxy.and_then(|proxy| proxy.user.as_ref()), ""),
            context: text(context, "The current one"),
            namespace: text(namespace, "The usual one"),
            instance: text(instance, "i-0123456789abcdef0"),
            profile: text(profile, "The usual one"),
            region: text(region, "The profile’s"),
            port: plain(&port, kind.default_port().to_string(), cx),
            password,
            private: matches!(
                way.and_then(Way::helper),
                Some(Helper::CloudSql { private: true })
            ),
        }
    }

    /// Those typed in, which the form listens to.
    pub(super) fn fields(&self) -> [&Entity<TextField>; 9] {
        [
            &self.host,
            &self.port,
            &self.user,
            &self.password,
            &self.context,
            &self.namespace,
            &self.instance,
            &self.profile,
            &self.region,
        ]
    }

    fn proxy(&self, cx: &App) -> Result<Way, Box<str>> {
        let host = typed(&self.host, cx)
            .ok_or("Fill in the proxy’s host, or pick another way to reach the database.")?;
        let user = typed(&self.user, cx);
        if user.is_none() && typed(&self.password, cx).is_some() {
            return Err("Fill in who signs in to the proxy, or leave its password empty.".into());
        }
        Ok(Way::Proxy(Proxy {
            kind: self.kind,
            host,
            port: guess::port(self.port.read(cx).text(), self.kind.default_port())?,
            user,
        }))
    }
}

impl Form {
    /// What is on the way, where this engine's servers can be reached so.
    pub(super) fn via(&self) -> Via {
        Via::reaching(self.engine)
            .find(|via| *via == self.picked_via)
            .unwrap_or(Via::Direct)
    }

    pub(super) fn go_via(&mut self, via: Via, cx: &mut Context<Self>) {
        self.picked_via = via;
        // What it asks for comes under it, which may be out of sight.
        if via != Via::Direct {
            self.scroll.scroll_to_bottom();
        }
        self.edited(cx);
    }

    /// An instance as Google's own addresses say it, `/cloudsql/` and its
    /// name, is no socket here: its proxy reaches it.
    pub(super) fn cloud_sql_follows(&mut self, cx: &mut Context<Self>) {
        let host = self.host.read(cx).text().trim();
        let socket = host.strip_prefix("/cloudsql/");
        let instance = socket.unwrap_or(host);
        // A name typed plainly picks the way only where none is picked.
        let follows = socket.is_some() || self.via() == Via::Direct;
        if !is_instance(instance) || !follows {
            return;
        }
        // The field is changed while it is read.
        let instance = instance.to_owned();
        self.picked_via = Via::CloudSql;
        self.host
            .update(cx, |field, cx| field.set_text(&instance, cx));
    }

    /// The names that say which environment the server is in: its own and,
    /// in a cluster, the cluster's and the namespace's. A loopback address
    /// past a bastion, a proxy or an instance is that machine's, not this
    /// Mac's: the bastion's name says more.
    pub(super) fn names_there(&self, cx: &App) -> String {
        let host = told_by(self.server(cx));
        let via = self.via();
        if via == Via::Direct {
            return host.to_owned();
        }
        let host = if guess::on_this_mac(host) { "" } else { host };
        if via == Via::Bastion {
            return format!("{host} {}", self.bastion.read(cx).text().trim());
        }
        if via != Via::Kubernetes {
            return host.to_owned();
        }
        let text = |field: &Entity<TextField>| typed(field, cx).unwrap_or_default();
        let fields = &self.through;
        format!(
            "{host} {} {}",
            text(&fields.context),
            text(&fields.namespace)
        )
    }

    /// Whether the database is this Mac's: a file on it, or a server.
    pub(super) fn is_here(&self, cx: &App) -> bool {
        if self.engine.takes_token() {
            let host = sequelizer_turso::Address::name_in(self.file.text(cx));
            return guess::on_this_mac(host);
        }
        if self.is_one_place() {
            let file = self.file.text(cx);
            return !file.is_empty() && !file.contains("://");
        }
        self.via() == Via::Direct && guess::on_this_mac(self.server(cx))
    }

    /// The environment suggested for what is typed.
    pub(super) fn environment_there(&self, cx: &App) -> Option<&sequelizer_store::Environment> {
        let names = self.names_there(cx);
        guess::environment(
            &self.environments,
            &names,
            self.called(cx),
            self.is_here(cx),
        )
    }

    /// What the server is reached through, as filled in.
    pub(super) fn way(&self, cx: &App) -> Result<Option<Way>, Box<str>> {
        let fields = &self.through;
        Ok(Some(match self.via() {
            Via::Direct => return Ok(None),
            Via::Bastion => Way::Bastion(self.bastion(cx)?),
            Via::Proxy => fields.proxy(cx)?,
            Via::Kubernetes => Way::Helper(Helper::Kubernetes {
                context: typed(&fields.context, cx),
                namespace: typed(&fields.namespace, cx),
            }),
            Via::Ssm => Way::Helper(Helper::Ssm {
                instance: typed(&fields.instance, cx)
                    .ok_or("Fill in the instance Session Manager goes through.")?,
                profile: typed(&fields.profile, cx),
                region: typed(&fields.region, cx),
            }),
            Via::CloudSql => Way::Helper(Helper::CloudSql {
                private: fields.private,
            }),
        }))
    }

    /// The secret typed for what is on the way.
    pub(super) const fn way_secret(&self) -> &Entity<TextField> {
        if matches!(self.picked_via, Via::Proxy) {
            &self.through.password
        } else {
            &self.ssh_passphrase
        }
    }

    /// The switch, and what the one picked asks for.
    pub(super) fn way_part(&self, body: Div, palette: &Palette, cx: &Context<Self>) -> Div {
        let via = self.via();
        let switch = segmented_with(
            10.,
            palette,
            "reach-it",
            Via::reaching(self.engine).map(|via| (via, via.name(), None)),
            via,
            cx,
            |form: &mut Self, via, _, cx| form.go_via(via, cx),
        );
        let body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(px(TIGHT))
                .child(label(palette, "Reach it", None))
                .child(div().flex().child(switch)),
        );
        let fields = &self.through;
        match via {
            Via::Direct => body,
            Via::Bastion => self.bastion_part(body, palette, cx),
            Via::Proxy => self.proxy_part(body, palette, cx),
            Via::Kubernetes => body
                .child(note(
                    palette,
                    "Sequelizer runs kubectl port-forward while a connection uses it.",
                ))
                .child(row([
                    (1., labeled(palette, "Context", None, &fields.context, false)),
                    (
                        1.,
                        labeled(palette, "Namespace", None, &fields.namespace, false),
                    ),
                ])),
            Via::Ssm => body
                .child(note(
                    palette,
                    "Sequelizer runs AWS Session Manager, through an instance that reaches the database, while a connection uses it.",
                ))
                .child(row([(
                    1.,
                    labeled(palette, "Instance", None, &fields.instance, false),
                )]))
                .child(row([
                    (
                        1.,
                        labeled(palette, "AWS profile", None, &fields.profile, false),
                    ),
                    (1., labeled(palette, "Region", None, &fields.region, false)),
                ])),
            Via::CloudSql => {
                let private = div()
                    .id("private-address")
                    .debug_selector(|| "private-address".to_owned())
                    .flex()
                    .items_center()
                    .gap(px(TIGHT))
                    .small()
                    .cursor_pointer()
                    .child(check_box(fields.private, palette))
                    .child("Use its private address")
                    .on_click(cx.listener(|form, _, _, cx| {
                        form.through.private = !form.through.private;
                        form.edited(cx);
                    }));
                body.child(note(
                    palette,
                    "Sequelizer runs cloud-sql-proxy, as whoever gcloud signed in, while a connection uses it. It encrypts all of it.",
                ))
                .child(div().flex().child(private))
            }
        }
    }

    fn proxy_part(&self, body: Div, palette: &Palette, cx: &Context<Self>) -> Div {
        let fields = &self.through;
        let kind = segmented(
            palette,
            "proxy-kind",
            [ProxyKind::Socks, ProxyKind::Http].map(|kind| (kind, kind.display_name(), None)),
            fields.kind,
            cx,
            |form: &mut Self, kind, _, cx| {
                form.through.kind = kind;
                form.through.port.update(cx, |field, cx| {
                    field.set_placeholder(kind.default_port().to_string());
                    cx.notify();
                });
                form.edited(cx);
            },
        );
        body.child(div().flex().child(kind))
            .child(row([
                (3., labeled(palette, "Proxy", None, &fields.host, false)),
                (1., labeled(palette, "Port", None, &fields.port, false)),
            ]))
            .child(row([
                (
                    1.,
                    labeled(
                        palette,
                        "Proxy user",
                        Some("if it asks for one"),
                        &fields.user,
                        false,
                    ),
                ),
                (
                    1.,
                    labeled(palette, "Proxy password", None, &fields.password, false),
                ),
            ]))
    }

    /// `SEQUELIZER_DEV_WAY=<a way as it is saved, a comma where it has a tab>`,
    /// and for a proxy `SEQUELIZER_DEV_WAY_PASSWORD`.
    pub(super) fn drive_way(&mut self, cx: &mut Context<Self>) {
        let spec = crate::switches::var("SEQUELIZER_DEV_WAY").unwrap_or_default();
        let Some(way) = Way::from_key(&spec.replace(',', "\t")) else {
            return;
        };
        self.picked_via = Via::of(Some(&way));
        self.through = ThroughFields::new(Some(&way), cx);
        if let Ok(password) = crate::switches::var("SEQUELIZER_DEV_WAY_PASSWORD") {
            self.through
                .password
                .update(cx, |field, cx| field.set_text(&password, cx));
        }
        self.edited(cx);
    }
}
