//! How files in a store are reached, for a lake and for a `DuckDB`
//! database alike: whose store it is, how it is signed in to, and what
//! that way needs. What few need is behind More options.

use gpui::{
    AnyElement, App, Context, Div, Entity, IntoElement, ParentElement as _, SharedString,
    Styled as _, div, prelude::*, px, rgb,
};
use sequelizer_engine::storage::{ObjectStore, SignIn, StoreKeys, StoreOptions, one_secret};
use sequelizer_store::SavedConnection;

use super::form::{Form, plain, secret};
use super::form_view::{check_box, labeled, note, row};
use crate::field::TextField;
use crate::theme::Palette;
use crate::theme::size::{S3, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::segmented;

/// Something a way in asks for, in a field of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    Id,
    Secret,
    Session,
    Region,
    Endpoint,
    Role,
    ExternalId,
    Tenant,
    KmsKey,
    Project,
}

/// Something that is so or isn't.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tick {
    BucketInHost,
    RequesterPays,
    Unchecked,
}

/// What a way in to a store asks for.
struct Asks {
    first: &'static [Ask],
    /// Behind More options.
    more: &'static [Ask],
    ticks: &'static [Tick],
}

const fn asks(store: ObjectStore, way: SignIn) -> Asks {
    use Ask::{Endpoint, ExternalId, Id, KmsKey, Project, Region, Role, Secret, Session, Tenant};
    const S3: &[Tick] = &[Tick::BucketInHost, Tick::RequesterPays, Tick::Unchecked];
    let (first, more, ticks): (&[Ask], &[Ask], &[Tick]) = match (store, way) {
        (ObjectStore::S3, SignIn::Profile) => {
            (&[Id, Region], &[Role, ExternalId, Endpoint, KmsKey], S3)
        }
        (ObjectStore::S3, SignIn::Anyone) => (
            &[Region, Endpoint],
            &[],
            &[Tick::BucketInHost, Tick::Unchecked],
        ),
        (ObjectStore::S3, _) => (&[Id, Secret, Region, Endpoint], &[Session, KmsKey], S3),
        (ObjectStore::R2, _) => (&[Id, Secret, Endpoint], &[Session], &[]),
        (ObjectStore::Gcs, SignIn::Token) => (&[Secret, Project], &[], &[]),
        (ObjectStore::Gcs, _) => (&[Id, Secret], &[], &[]),
        (ObjectStore::Azure, SignIn::ConnectionString) => (&[Secret], &[], &[]),
        (ObjectStore::Azure, SignIn::Principal) => (&[Tenant, Id, Secret, Endpoint], &[], &[]),
        (ObjectStore::Azure, SignIn::AzureLogin) => (&[Endpoint, Tenant], &[], &[]),
        (ObjectStore::Azure, SignIn::Anyone) => (&[Endpoint], &[], &[]),
        (ObjectStore::Azure | ObjectStore::Web, _) => (&[Endpoint, Secret], &[], &[]),
    };
    Asks { first, more, ticks }
}

/// What a field is called, and what is said beside that.
const fn called(store: ObjectStore, way: SignIn, ask: Ask) -> (&'static str, Option<&'static str>) {
    match (ask, store, way) {
        (Ask::Id, _, SignIn::Profile) => ("Profile", None),
        (Ask::Id, _, SignIn::Principal) => ("Application ID", None),
        (Ask::Id, ..) => ("Key ID", None),
        (Ask::Secret, _, SignIn::Token) => ("Token", None),
        (Ask::Secret, _, SignIn::ConnectionString) => ("Connection string", None),
        (Ask::Secret, _, SignIn::Principal) => ("Client secret", None),
        (Ask::Secret, ObjectStore::Azure, _) => ("Account key", None),
        (Ask::Secret, ..) => ("Secret", None),
        (Ask::Session, ..) => ("Session token", Some("for a key that runs out")),
        (Ask::Region, _, SignIn::Profile) => ("Region", Some("if not the profile’s")),
        (Ask::Region, ..) => ("Region", None),
        (Ask::Endpoint, ObjectStore::R2, _) => ("Account ID", None),
        (Ask::Endpoint, ObjectStore::Azure, _) => ("Storage account", None),
        (Ask::Endpoint, ObjectStore::Web, _) => ("Address", None),
        (Ask::Endpoint, ..) => ("Endpoint", Some("if not Amazon’s")),
        (Ask::Role, ..) => ("Role to take on", Some("its ARN")),
        (Ask::ExternalId, ..) => ("External ID", Some("if the role wants one")),
        (Ask::Tenant, _, SignIn::AzureLogin) => ("Tenant ID", Some("if not your usual one")),
        (Ask::Tenant, ..) => ("Tenant ID", None),
        (Ask::KmsKey, ..) => ("KMS key", Some("to write with")),
        (Ask::Project, ..) => ("Billing project", Some("if reading is paid for")),
    }
}

/// What the way in is, in a sentence or two.
const fn about(store: ObjectStore, way: SignIn) -> &'static str {
    match (store, way) {
        (ObjectStore::S3, SignIn::Profile) => {
            "A profile in ~/.aws, with keys, single sign-on or a role. It is read each time you connect and signed in again before it runs out; nothing of it is kept here."
        }
        (ObjectStore::S3, SignIn::Anyone) => {
            "A bucket anyone may read, where its region or address has to be said."
        }
        (ObjectStore::S3, _) => {
            "Amazon S3, or any store that speaks its API, such as MinIO: give that one’s address as the endpoint, starting with http:// if it has no TLS."
        }
        (ObjectStore::R2, _) => "An R2 API token’s key, and the account it belongs to.",
        (ObjectStore::Gcs, SignIn::Token) => {
            "An access token, as gcloud auth print-access-token gives. It lasts about an hour: a key lasts."
        }
        (ObjectStore::Gcs, _) => {
            "An HMAC key: in the Google Cloud console, Cloud Storage › Settings › Interoperability."
        }
        (ObjectStore::Azure, SignIn::ConnectionString) => {
            "In the Azure portal, the storage account › Access keys. One with a shared access signature works too."
        }
        (ObjectStore::Azure, SignIn::Principal) => {
            "An application registered in Microsoft Entra, allowed to read the account’s blobs."
        }
        (ObjectStore::Azure, SignIn::AzureLogin) => {
            "Whoever az login signed in on this Mac, asked each time you connect; nothing of it is kept here."
        }
        (ObjectStore::Azure, SignIn::Anyone) => "Containers anyone may read, in this account.",
        (ObjectStore::Azure, SignIn::Token) => {
            "An access token for storage.azure.com. It lasts about an hour."
        }
        (ObjectStore::Azure, _) => "In the Azure portal, the storage account › Access keys.",
        (ObjectStore::Web, _) => {
            "A token sent with what is read under this address, and nowhere else. Files anyone may read need none."
        }
    }
}

pub(super) struct StoreFields {
    /// Whose keys the files are reached with; `None`: none are needed.
    store: Option<ObjectStore>,
    way: SignIn,
    /// The store was picked, rather than following from where files are.
    picked: bool,
    /// More options are shown.
    more: bool,
    id: Entity<TextField>,
    pub(super) secret: Entity<TextField>,
    session: Entity<TextField>,
    region: Entity<TextField>,
    endpoint: Entity<TextField>,
    role: Entity<TextField>,
    external_id: Entity<TextField>,
    tenant: Entity<TextField>,
    kms_key: Entity<TextField>,
    project: Entity<TextField>,
    ticked: Vec<Tick>,
}

impl StoreFields {
    pub(super) fn new(saved: Option<&SavedConnection>, cx: &mut App) -> Self {
        let keys = saved.and_then(|saved| saved.keys.as_ref());
        let more = keys.map(|keys| &keys.more);
        let mut text =
            |value: Option<&Box<str>>, hint| plain(value.map_or("", |value| &**value), hint, cx);
        let ticks = more.map(|more| {
            [
                (Tick::BucketInHost, more.bucket_in_host),
                (Tick::RequesterPays, more.requester_pays),
                (Tick::Unchecked, more.unchecked),
            ]
        });
        let of = |pick: fn(&StoreOptions) -> &Option<Box<str>>| more.and_then(|m| pick(m).as_ref());
        Self {
            store: keys.map(|keys| keys.store),
            way: keys.map_or(SignIn::Key, |keys| keys.way),
            picked: saved.is_some(),
            more: more.is_some_and(|more| *more != StoreOptions::default()),
            id: text(keys.map(|keys| &keys.id), ""),
            region: text(keys.and_then(|keys| keys.region.as_ref()), "us-east-1"),
            endpoint: text(keys.and_then(|keys| keys.endpoint.as_ref()), ""),
            role: text(of(|more| &more.role), "arn:aws:iam::…:role/…"),
            external_id: text(of(|more| &more.external_id), ""),
            tenant: text(of(|more| &more.tenant), ""),
            kms_key: text(of(|more| &more.kms_key), ""),
            project: text(of(|more| &more.project), ""),
            session: secret(false, cx),
            secret: secret(keys.is_some_and(|keys| keys.way.has_secret()), cx),
            ticked: ticks
                .into_iter()
                .flatten()
                .filter_map(|(tick, on)| on.then_some(tick))
                .collect(),
        }
    }

    /// Its text fields, for the form to listen to.
    pub(super) const fn fields(&self) -> [&Entity<TextField>; 10] {
        [
            &self.id,
            &self.secret,
            &self.session,
            &self.region,
            &self.endpoint,
            &self.role,
            &self.external_id,
            &self.tenant,
            &self.kms_key,
            &self.project,
        ]
    }

    const fn field(&self, ask: Ask) -> &Entity<TextField> {
        match ask {
            Ask::Id => &self.id,
            Ask::Secret => &self.secret,
            Ask::Session => &self.session,
            Ask::Region => &self.region,
            Ask::Endpoint => &self.endpoint,
            Ask::Role => &self.role,
            Ask::ExternalId => &self.external_id,
            Ask::Tenant => &self.tenant,
            Ask::KmsKey => &self.kms_key,
            Ask::Project => &self.project,
        }
    }

    /// The store the files at `path` say they are in, until one is picked.
    pub(super) fn follow(&mut self, path: &str) {
        if self.picked {
            return;
        }
        // Most files on the web are anyone's to read.
        let store = ObjectStore::of(path).filter(|store| *store != ObjectStore::Web);
        if store != self.store {
            self.pick(store);
        }
    }

    /// Asks for a key to `store`: the field it starts with.
    pub(super) fn ask_for_key(&mut self, store: ObjectStore) -> &Entity<TextField> {
        self.picked = true;
        self.pick(Some(store));
        let first = asks(store, self.way).first.first().copied();
        self.field(first.unwrap_or(Ask::Id))
    }

    fn pick(&mut self, store: Option<ObjectStore>) {
        self.store = store;
        let ways = store.map_or(&[][..], ObjectStore::ways);
        if !ways.contains(&self.way) {
            self.way = ways.first().copied().unwrap_or(SignIn::Key);
        }
    }

    /// How the files are reached, as typed, or what is missing. `kept` is
    /// how they were for the connection being edited, its secret kept.
    pub(super) fn keys(
        &self,
        kept: Option<&StoreKeys>,
        cx: &App,
    ) -> Result<Option<StoreKeys>, Box<str>> {
        let Some(store) = self.store else {
            return Ok(None);
        };
        let way = self.way;
        let asks = asks(store, way);
        let is_asked = |ask| asks.first.contains(&ask) || asks.more.contains(&ask);
        // What another way in asked for is left out, though still typed.
        let text = |ask| -> Option<Box<str>> {
            let text = self.field(ask).read(cx).text().trim();
            (is_asked(ask) && !text.is_empty()).then(|| text.into())
        };
        let needs = |ask| match ask {
            Ask::Id => true,
            Ask::Secret => {
                // The one kept is only good for the way in it was kept for.
                let is_kept = kept.is_some_and(|kept| (kept.store, kept.way) == (store, way));
                !is_kept || text(Ask::Session).is_some()
            }
            Ask::Endpoint => store != ObjectStore::S3,
            Ask::Tenant => way == SignIn::Principal,
            _ => false,
        };
        let missing = asks
            .first
            .iter()
            .find(|ask| needs(**ask) && text(**ask).is_none());
        if let Some(missing) = missing {
            let (name, _) = called(store, way, *missing);
            return Err(format!("Fill in the {}, under Files.", lower_first(name)).into());
        }
        let is_ticked = |tick| asks.ticks.contains(&tick) && self.ticked.contains(&tick);
        Ok(Some(StoreKeys {
            store,
            way,
            id: text(Ask::Id).unwrap_or_default(),
            region: text(Ask::Region),
            endpoint: text(Ask::Endpoint),
            more: StoreOptions {
                role: text(Ask::Role),
                external_id: text(Ask::ExternalId),
                tenant: text(Ask::Tenant),
                kms_key: text(Ask::KmsKey),
                project: text(Ask::Project),
                bucket_in_host: is_ticked(Tick::BucketInHost),
                requester_pays: is_ticked(Tick::RequesterPays),
                unchecked: is_ticked(Tick::Unchecked),
            },
        }))
    }

    /// The secret typed now, for a way in that has one.
    pub(super) fn typed_secret(&self, cx: &App) -> Option<Box<str>> {
        let store = self.store.filter(|_| self.way.has_secret())?;
        let typed = self.secret.read(cx).text().trim();
        let session = self.session.read(cx).text().trim();
        let session = if asks(store, self.way).more.contains(&Ask::Session) {
            session
        } else {
            ""
        };
        (!typed.is_empty()).then(|| one_secret(typed, session))
    }

    /// Whose store it is, for the chips under an address.
    pub(super) fn said(&self) -> Option<SharedString> {
        self.store.map(|store| store.display_name().into())
    }

    /// `SEQUELIZER_DEV_STORE`, taken apart; see `Form::drive_store`.
    fn drive(&mut self, spec: &str, cx: &mut Context<Form>) {
        let mut parts = spec.split(',');
        let which = parts.next().unwrap_or_default();
        let (store, way) = which.split_once(':').unwrap_or((which, ""));
        self.picked = true;
        self.pick(ObjectStore::from_key(store));
        if let Some(way) = SignIn::from_key(way) {
            self.way = way;
        }
        for ask in [Ask::Id, Ask::Secret, Ask::Region, Ask::Endpoint] {
            let value = parts.next().unwrap_or_default();
            self.field(ask)
                .update(cx, |field, cx| field.set_text(value, cx));
        }
        self.more = parts.next() == Some("more");
    }
}

/// `text` in the middle of a sentence; `ID` and `KMS` stay as they are.
fn lower_first(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next();
    first
        .into_iter()
        .flat_map(char::to_lowercase)
        .chain(letters)
        .collect()
}

impl Form {
    /// Whose store the files are in, how it is signed in to, and what that
    /// needs. `none` is what is said where no key is needed.
    pub(super) fn store_part(
        &self,
        body: Div,
        none: &'static str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let stores = segmented(
            palette,
            "store",
            [
                (None, "No key", None),
                (Some(ObjectStore::S3), "S3", None),
                (Some(ObjectStore::R2), "Cloudflare R2", None),
                (Some(ObjectStore::Gcs), "Google Cloud", None),
                (Some(ObjectStore::Azure), "Azure", None),
                (Some(ObjectStore::Web), "Web", None),
            ],
            self.store.store,
            cx,
            |form: &mut Self, store, _, cx| {
                form.store.picked = true;
                form.store.pick(store);
                form.edited(cx);
            },
        );
        let body = body.child(div().flex().child(stores));
        let Some(store) = self.store.store else {
            return body.child(note(palette, none));
        };
        let way = self.store.way;
        let asks = asks(store, way);
        let ways = (store.ways().len() > 1).then(|| {
            div().flex().child(segmented(
                palette,
                "sign-in",
                store
                    .ways()
                    .iter()
                    .map(|way| (*way, way.display_name(), None)),
                way,
                cx,
                |form: &mut Self, way, _, cx| {
                    form.store.way = way;
                    form.edited(cx);
                },
            ))
        });
        let has_more = !asks.more.is_empty() || !asks.ticks.is_empty();
        body.children(ways)
            .children(self.asked(store, asks.first, palette))
            .child(note(palette, about(store, way)))
            .when(has_more, |d| {
                d.child(div().flex().child(self.more_link(palette, cx)))
            })
            .when(has_more && self.store.more, |d| {
                d.children(self.asked(store, asks.more, palette))
                    .child(self.ticks(asks.ticks, palette, cx))
            })
    }

    /// The fields for `asked`, two to a row.
    fn asked(&self, store: ObjectStore, asked: &[Ask], palette: &Palette) -> Vec<Div> {
        let cell = |ask: &Ask| -> AnyElement {
            let (name, aside) = called(store, self.store.way, *ask);
            labeled(palette, name, aside, self.store.field(*ask), false)
        };
        asked
            .chunks(2)
            .map(|pair| match pair {
                [one, other] => row([(1., cell(one)), (1., cell(other))]),
                // A connection string is long: it has the row to itself.
                [Ask::Secret] => row([(1., cell(&Ask::Secret))]),
                one => {
                    let one = one.first().map(cell);
                    row([
                        (1., one.unwrap_or_else(|| div().into_any_element())),
                        (1., div().into_any_element()),
                    ])
                }
            })
            .collect()
    }

    fn more_link(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let shown = self.store.more;
        div()
            .id("store-more")
            .debug_selector(|| "store-more".to_owned())
            .small()
            .cursor_pointer()
            .text_color(rgb(palette.accent))
            .child(if shown {
                "Fewer options"
            } else {
                "More options"
            })
            .on_click(cx.listener(|form, _, _, cx| {
                form.store.more = !form.store.more;
                cx.notify();
            }))
    }

    fn ticks(&self, ticks: &'static [Tick], palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .children(ticks.iter().map(|tick| {
                let words = match tick {
                    Tick::BucketInHost => "The bucket’s name is part of the endpoint’s host",
                    Tick::RequesterPays => "Reading it is on my bill (requester pays)",
                    Tick::Unchecked => {
                        "Don’t check the endpoint’s certificate: only on a network you trust"
                    }
                };
                div()
                    .id(words)
                    .flex()
                    .items_center()
                    .gap(px(TIGHT))
                    .small()
                    .cursor_pointer()
                    .child(check_box(self.store.ticked.contains(tick), palette))
                    .child(words)
                    .on_click(cx.listener(move |form, _, _, cx| {
                        let ticked = &mut form.store.ticked;
                        if ticked.contains(tick) {
                            ticked.retain(|on| on != tick);
                        } else {
                            ticked.push(*tick);
                        }
                        form.edited(cx);
                    }))
            }))
    }

    /// `SEQUELIZER_DEV_STORE=<store>[:<way in>],<id>,<secret>[,<region>[,<endpoint>[,more]]]`,
    /// each by its `key`: types what signs in to a store. For development,
    /// never in normal use.
    pub(super) fn drive_store(&mut self, cx: &mut Context<Self>) {
        if let Ok(spec) = crate::switches::var("SEQUELIZER_DEV_STORE") {
            self.store.drive(&spec, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_way_in_asks_for_the_secret_it_has_and_no_other() {
        for store in ObjectStore::ALL {
            for way in store.ways() {
                let asks = asks(store, *way);
                assert_eq!(
                    asks.first.contains(&Ask::Secret),
                    way.has_secret(),
                    "{store:?} {way:?}"
                );
                assert_ne!(about(store, *way), "");
            }
        }
    }

    fn type_in(field: &Entity<TextField>, text: &str, cx: &mut App) {
        field.update(cx, |field, cx| field.set_text(text, cx));
    }

    #[gpui::test]
    fn the_store_follows_from_the_path_until_one_is_picked(cx: &gpui::TestAppContext) {
        cx.update(|cx| {
            let mut fields = StoreFields::new(None, cx);
            fields.follow("s3://lake/a.duckdb");
            assert_eq!(fields.store, Some(ObjectStore::S3));
            fields.follow("az://lake/a.duckdb");
            assert_eq!(fields.store, Some(ObjectStore::Azure));
            fields.follow("https://example.com/a.duckdb");
            assert_eq!(fields.store, None);
            fields.picked = true;
            fields.follow("s3://lake/a.duckdb");
            assert_eq!(fields.store, None);
        });
    }

    #[gpui::test]
    fn what_a_way_in_needs_is_asked_for_and_the_rest_left_out(cx: &gpui::TestAppContext) {
        cx.update(|cx| {
            let mut fields = StoreFields::new(None, cx);
            fields.pick(Some(ObjectStore::S3));
            let why = fields.keys(None, cx).unwrap_err();
            assert_eq!(&*why, "Fill in the key ID, under Files.");
            type_in(&fields.id, "AKIA", cx);
            let why = fields.keys(None, cx).unwrap_err();
            assert_eq!(&*why, "Fill in the secret, under Files.");
            type_in(&fields.secret, "s", cx);
            type_in(&fields.session, "t", cx);
            let keys = fields.keys(None, cx).unwrap().unwrap();
            assert_eq!(fields.typed_secret(cx).as_deref(), Some("s\nt"));

            // Edited: the secret kept does for the same way in alone.
            type_in(&fields.secret, "", cx);
            fields.keys(Some(&keys), cx).unwrap_err();
            type_in(&fields.session, "", cx);
            fields.keys(Some(&keys), cx).unwrap();
            fields.pick(Some(ObjectStore::R2));
            type_in(&fields.endpoint, "account", cx);
            fields.keys(Some(&keys), cx).unwrap_err();

            // A profile has no secret, and one typed before isn't kept.
            type_in(&fields.secret, "s", cx);
            fields.pick(Some(ObjectStore::S3));
            fields.way = SignIn::Profile;
            fields.keys(None, cx).unwrap().unwrap();
            assert_eq!(fields.typed_secret(cx), None);
        });
    }

    #[test]
    fn a_label_goes_in_a_sentence() {
        assert_eq!(lower_first("Key ID"), "key ID");
        assert_eq!(lower_first(""), "");
    }
}
