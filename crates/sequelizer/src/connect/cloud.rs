//! A login a cloud vouches for, on the form: whose, and as whom. Its
//! password is made as each connection opens (`db/cloud.rs`), so none is
//! typed and none is kept.

use gpui::{App, Context, Div, Entity, ParentElement as _, Styled as _, div, px};
use sequelizer_engine::TlsMode;
use sequelizer_engine::cloud::{Cloud, CloudLogin, region_of};
use sequelizer_store::{PasswordFrom, SavedConnection};

use super::form::{Form, plain};
use super::form_view::{label, labeled, note, row};
use super::guess;
use crate::field::TextField;
use crate::theme::Palette;
use crate::theme::size::TIGHT;
use crate::ui::segmented;

pub(super) struct CloudFields {
    /// Whose login it is; `None`: a password signs in.
    by: Option<Cloud>,
    profile: Entity<TextField>,
    region: Entity<TextField>,
    tenant: Entity<TextField>,
}

/// What it takes there, in a sentence or two.
const fn about(cloud: Cloud) -> &'static str {
    match cloud {
        Cloud::Aws => {
            "IAM, for RDS and Aurora: a password is signed on this Mac as each connection opens, with a profile in ~/.aws, and none is kept. To verify the server, choose Amazon’s global-bundle.pem under Certificates…"
        }
        Cloud::Azure => {
            "Whoever az login signed in on this Mac, asked as each connection opens. The user is their name in Microsoft Entra."
        }
        Cloud::Google => {
            "Whoever gcloud auth login signed in on this Mac, asked as each connection opens. For PostgreSQL the user is their whole email; for MySQL, what comes before the @."
        }
    }
}

impl CloudFields {
    pub(super) fn new(saved: Option<&SavedConnection>, cx: &mut App) -> Self {
        let login = match saved.map(|saved| &saved.password) {
            Some(PasswordFrom::Cloud(login)) => Some(login),
            _ => None,
        };
        let (profile, region, tenant) = match login {
            Some(CloudLogin::Aws { profile, region }) => (Some(profile), region.as_ref(), None),
            Some(CloudLogin::Azure { tenant }) => (None, None, tenant.as_ref()),
            Some(CloudLogin::Google) | None => (None, None, None),
        };
        let mut text =
            |value: Option<&Box<str>>, hint| plain(value.map_or("", |value| &**value), hint, cx);
        Self {
            by: login.map(CloudLogin::cloud),
            profile: text(profile, "default"),
            region: text(region, "The profile’s"),
            tenant: text(tenant, "The usual one"),
        }
    }

    /// Those typed in, which the form listens to.
    pub(super) fn fields(&self) -> [&Entity<TextField>; 3] {
        [&self.profile, &self.region, &self.tenant]
    }

    /// A password was given, so it is what signs in.
    pub(super) const fn by_password(&mut self) {
        self.by = None;
    }

    fn login(&self, cx: &App) -> Option<CloudLogin> {
        let typed = |field: &Entity<TextField>| -> Option<Box<str>> {
            let text = field.read(cx).text().trim();
            (!text.is_empty()).then(|| text.into())
        };
        Some(match self.by? {
            Cloud::Aws => CloudLogin::Aws {
                profile: typed(&self.profile).unwrap_or_else(|| "default".into()),
                region: typed(&self.region),
            },
            Cloud::Azure => CloudLogin::Azure {
                tenant: typed(&self.tenant),
            },
            Cloud::Google => CloudLogin::Google,
        })
    }
}

impl Form {
    /// The cloud that vouches for the login, where one is picked and this
    /// engine's databases take one.
    pub(super) fn cloud(&self) -> Option<Cloud> {
        let by = self.cloud.by?;
        Cloud::vouching_for(self.engine).contains(&by).then_some(by)
    }

    /// Where the password comes from, as picked now.
    pub(super) fn password_source(&self, cx: &App) -> PasswordFrom {
        let login = self.cloud().and_then(|_| self.cloud.login(cx));
        login.map_or_else(|| self.password_from.clone(), PasswordFrom::Cloud)
    }

    pub(super) fn sign_in_by(&mut self, by: Option<Cloud>, cx: &mut Context<Self>) {
        self.cloud.by = by;
        self.edited(cx);
    }

    /// Why the login picked can't be used as the rest is filled in.
    pub(super) fn cloud_problem(&self, host: &str) -> Option<String> {
        let cloud = self.cloud()?;
        // One on this Mac is a tunnel or a proxy, which encrypts it, as
        // Google's own does.
        let sure = guess::on_this_mac(host) || self.via().encrypts();
        (self.tls == TlsMode::Off && !sure).then(|| {
            format!(
                "{} lets a login in only over an encrypted connection: pick Required or Verify the server under Encryption.",
                cloud.display_name()
            )
        })
    }

    /// The region follows from the address, where it says one.
    pub(super) fn region_follows(&self, cx: &mut Context<Self>) {
        let region = region_of(self.host.read(cx).text().trim())
            .unwrap_or("The profile’s")
            .to_owned();
        self.cloud.region.update(cx, |field, cx| {
            field.set_placeholder(region);
            cx.notify();
        });
    }

    /// `SEQUELIZER_DEV_CLOUD=aws:<region>:<profile>|azure:<tenant>|google`.
    pub(super) fn drive_cloud(&mut self, cx: &mut Context<Self>) {
        let spec = crate::switches::var("SEQUELIZER_DEV_CLOUD").unwrap_or_default();
        let Some(login) = CloudLogin::from_key(&spec) else {
            return;
        };
        let fill = |field: &Entity<TextField>, text: Option<&str>, cx: &mut Context<Self>| {
            field.update(cx, |field, cx| {
                field.set_text(text.unwrap_or_default(), cx);
            });
        };
        match &login {
            CloudLogin::Aws { profile, region } => {
                fill(&self.cloud.profile, Some(profile), cx);
                fill(&self.cloud.region, region.as_deref(), cx);
            }
            CloudLogin::Azure { tenant } => fill(&self.cloud.tenant, tenant.as_deref(), cx),
            CloudLogin::Google => {}
        }
        self.sign_in_by(Some(login.cloud()), cx);
    }

    /// What signs in: the password's own row, or a cloud's login; and the
    /// switch between them, for an engine whose databases take one.
    pub(super) fn sign_in_part(
        &self,
        body: Div,
        password: Div,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let clouds = Cloud::vouching_for(self.engine);
        if clouds.is_empty() {
            return body.child(password);
        }
        let choices = clouds
            .iter()
            .map(|cloud| (Some(*cloud), cloud.display_name(), None));
        let switch = segmented(
            palette,
            "sign-in-with",
            std::iter::once((None, "Password", None)).chain(choices),
            self.cloud(),
            cx,
            |form: &mut Self, by, _, cx| form.sign_in_by(by, cx),
        );
        let body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(px(TIGHT))
                .child(label(palette, "Sign in with", None))
                .child(div().flex().child(switch)),
        );
        let Some(cloud) = self.cloud() else {
            return body.child(password);
        };
        let fields = &self.cloud;
        let body = match cloud {
            Cloud::Aws => body.child(row([
                (
                    1.,
                    labeled(palette, "AWS profile", None, &fields.profile, false),
                ),
                (1., labeled(palette, "Region", None, &fields.region, false)),
            ])),
            Cloud::Azure => body.child(row([(
                1.,
                labeled(
                    palette,
                    "Tenant",
                    Some("if it isn’t the usual one"),
                    &fields.tenant,
                    false,
                ),
            )])),
            Cloud::Google => body,
        };
        body.child(note(palette, about(cloud)))
    }
}
