//! What the form asks for a lake: what lists its tables (a PostgreSQL
//! database, or a file), how its files are reached, and where a new one
//! would keep them. A `ducklake:` address, or the whole `ATTACH`, is read
//! into the same fields.

use std::path::PathBuf;

use gpui::{
    AnyElement, App, Context, Div, Entity, IntoElement, ParentElement as _, SharedString,
    Styled as _, div, prelude::*, px, rgb,
};
use sequelizer_engine::Engine;
use sequelizer_engine::lake::{LakeCatalog, LakePlace, ObjectStore, StoreKeys};
use sequelizer_lake::{Pasted, PastedCatalog};
use sequelizer_store::SavedConnection;

use super::form::{Form, Tab, plain, secret};
use super::form_view::{check_box, label, labeled, note, row};
use crate::db::LakeTarget;
use crate::field::TextField;
use crate::theme::Palette;
use crate::theme::size::{S2, S3, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::{Button, segmented};

/// What lists the lake's tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lists {
    Postgres,
    DuckDb,
    Sqlite,
}

/// A path to choose in the system's panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Chosen {
    Catalog,
    Files,
}

pub(super) struct LakeFields {
    pub(super) lists: Lists,
    /// The catalog's file, when it is one.
    path: Entity<TextField>,
    /// The PostgreSQL schema the lake's own tables are in.
    schema: Entity<TextField>,
    /// Whose keys the files are reached with; `None`: none are needed.
    store: Option<ObjectStore>,
    key_id: Entity<TextField>,
    pub(super) key_secret: Entity<TextField>,
    region: Entity<TextField>,
    endpoint: Entity<TextField>,
    /// Make a new lake where there is none.
    make: bool,
    /// Where a new one keeps its files.
    files: Entity<TextField>,
}

impl LakeFields {
    pub(super) fn new(saved: Option<&SavedConnection>, cx: &mut App) -> Self {
        let place = saved.and_then(|saved| saved.lake.as_ref());
        let keys = place.and_then(|place| place.keys.as_ref());
        let schema = place.and_then(|place| match &place.catalog {
            LakeCatalog::Postgres { schema } => schema.as_deref(),
            LakeCatalog::DuckDb { .. } | LakeCatalog::Sqlite { .. } => None,
        });
        Self {
            lists: match place.map(|place| &place.catalog) {
                Some(LakeCatalog::DuckDb { .. }) => Lists::DuckDb,
                Some(LakeCatalog::Sqlite { .. }) => Lists::Sqlite,
                Some(LakeCatalog::Postgres { .. }) | None => Lists::Postgres,
            },
            path: plain(
                place
                    .and_then(|place| place.catalog.path())
                    .unwrap_or_default(),
                "~/lakes/shop.ducklake",
                cx,
            ),
            schema: plain(schema.unwrap_or_default(), "public", cx),
            store: keys.map(|keys| keys.store),
            key_id: plain(keys.map_or("", |keys| &keys.id), "", cx),
            key_secret: secret(keys.is_some(), cx),
            region: plain(
                keys.and_then(|keys| keys.region.as_deref())
                    .unwrap_or_default(),
                "us-east-1",
                cx,
            ),
            endpoint: plain(
                keys.and_then(|keys| keys.endpoint.as_deref())
                    .unwrap_or_default(),
                "",
                cx,
            ),
            make: false,
            files: plain("", "s3://bucket/shop/", cx),
        }
    }

    /// Its text fields, for the form to listen to.
    pub(super) const fn fields(&self) -> [&Entity<TextField>; 7] {
        [
            &self.path,
            &self.schema,
            &self.key_id,
            &self.key_secret,
            &self.region,
            &self.endpoint,
            &self.files,
        ]
    }

    /// Where the lake is, as typed, or what is missing.
    pub(super) fn place(&self, cx: &App) -> Result<LakeTarget, Box<str>> {
        let text = |field: &Entity<TextField>| -> Option<Box<str>> {
            let text = field.read(cx).text().trim();
            (!text.is_empty()).then(|| text.into())
        };
        let path = || {
            text(&self.path)
                .map(|path| at_home(&path))
                .ok_or("Fill in where the lake’s catalog file is.")
        };
        let catalog = match self.lists {
            Lists::Postgres => LakeCatalog::Postgres {
                schema: text(&self.schema),
            },
            Lists::DuckDb => LakeCatalog::DuckDb { path: path()? },
            Lists::Sqlite => LakeCatalog::Sqlite { path: path()? },
        };
        let keys = match self.store {
            Some(store) => {
                let id = text(&self.key_id).ok_or("Fill in the key’s ID, under Files.")?;
                let endpoint = text(&self.endpoint);
                if store == ObjectStore::R2 && endpoint.is_none() {
                    return Err("Fill in the Cloudflare account’s ID, under Files.".into());
                }
                Some(StoreKeys {
                    store,
                    id,
                    region: text(&self.region).filter(|_| store == ObjectStore::S3),
                    endpoint: endpoint.filter(|_| store != ObjectStore::Gcs),
                })
            }
            None => None,
        };
        let make = if self.make {
            let files = text(&self.files)
                .ok_or("Fill in where the new lake keeps its files, under Files.")?;
            Some(at_home(&files))
        } else {
            None
        };
        Ok(LakeTarget {
            place: LakePlace { catalog, keys },
            reach_files: true,
            make,
        })
    }

    /// The catalog's file, when it is one.
    fn file<'a>(&self, cx: &'a App) -> Option<&'a str> {
        (self.lists != Lists::Postgres).then(|| self.path.read(cx).text().trim())
    }
}

/// `path` with a leading `~` as the person's own folder.
fn at_home(path: &str) -> Box<str> {
    match (path.strip_prefix("~/"), std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest).to_string_lossy().into(),
        _ => path.into(),
    }
}

/// Whose keys files at `path` are opened with, by how it starts.
fn store_of(path: &str) -> Option<ObjectStore> {
    let (scheme, _) = path.split_once("://")?;
    match scheme.to_ascii_lowercase().as_str() {
        "s3" | "s3a" | "s3n" => Some(ObjectStore::S3),
        "r2" => Some(ObjectStore::R2),
        "gcs" | "gs" => Some(ObjectStore::Gcs),
        _ => None,
    }
}

impl Form {
    /// Whether it is a lake that is typed.
    pub(super) fn is_lake(&self) -> bool {
        self.engine == Engine::DuckLake
    }

    /// Whether the catalog is a file: no server, login or encryption.
    pub(super) fn is_file(&self) -> bool {
        self.is_lake() && self.lake.lists != Lists::Postgres
    }

    /// The engine, picked from its chip.
    pub(super) fn pick_engine(&mut self, engine: Engine, cx: &mut Context<Self>) {
        self.soon = None;
        if self.engine != engine {
            self.engine = engine;
            // Each has tabs of its own; the first is where to paste.
            self.tab = Tab::Url;
            self.url.update(cx, |field, cx| {
                field.set_placeholder(address_hint(engine));
                cx.notify();
            });
            self.edited(cx);
        }
        cx.notify();
    }

    /// What the lake would be called: its database, or its file's name.
    pub(super) fn called<'a>(&'a self, cx: &'a App) -> &'a str {
        match self.lake.file(cx) {
            Some(path) if self.is_lake() => sequelizer_engine::lake::name_of(path),
            _ => self.database.read(cx).text().trim(),
        }
    }

    /// Whether what a lake needs is there.
    pub(super) fn lake_filled(&self, cx: &App) -> bool {
        let has = |field: &Entity<TextField>| !field.read(cx).text().trim().is_empty();
        (!self.is_file() || has(&self.lake.path))
            && (self.lake.store.is_none() || has(&self.lake.key_id))
            && (!self.lake.make || has(&self.lake.files))
    }

    /// A lake's address, pasted: its parts, each in its field.
    pub(super) fn lake_pasted(&mut self, pasted: Pasted, cx: &mut Context<Self>) {
        let fill = |field: &Entity<TextField>, value: &str, cx: &mut Context<Self>| {
            field.update(cx, |field, cx| field.set_text(value, cx));
        };
        match pasted.catalog {
            Some(PastedCatalog::Postgres(words)) => {
                self.lake.lists = Lists::Postgres;
                self.catalog_pasted(&words, cx);
            }
            Some(PastedCatalog::DuckDb(path)) => {
                self.lake.lists = Lists::DuckDb;
                fill(&self.lake.path, &path, cx);
            }
            Some(PastedCatalog::Sqlite(path)) => {
                self.lake.lists = Lists::Sqlite;
                fill(&self.lake.path, &path, cx);
            }
            None => {}
        }
        if let Some(files) = pasted.data_path {
            if self.lake.store.is_none() {
                self.lake.store = store_of(&files);
            }
            fill(&self.lake.files, &files, cx);
        }
    }

    /// The PostgreSQL a pasted lake is listed in, in libpq's words or as
    /// a URL.
    fn catalog_pasted(&mut self, words: &[(String, String)], cx: &mut Context<Self>) {
        let said = |wanted: &str| words.iter().find(|(word, _)| word == wanted);
        let address = said("url").map_or_else(
            || {
                ["host", "port", "user", "password", "dbname", "sslmode"]
                    .into_iter()
                    .filter_map(said)
                    .map(|(word, value)| {
                        if word == "sslmode" {
                            return format!("{word}={value}");
                        }
                        let value = value.replace('\\', "\\\\").replace('\'', "\\'");
                        format!("{word}='{value}'")
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            },
            // The reader's own copy.
            |(_, url)| url.clone(),
        );
        match crate::db::read_address(&address) {
            Ok(read) => self.fill_server(&read, cx),
            Err(error) => self.unreadable(&error),
        }
    }

    /// Make a new lake, asked where there is none: where its files go is
    /// asked next.
    pub(super) fn make_new_lake(&mut self, cx: &mut Context<Self>) {
        self.lake.make = true;
        self.tab = Tab::Files;
        self.edited(cx);
    }

    /// Opens the system's panel to choose a path.
    fn choose_path(which: Chosen, cx: &Context<Self>) {
        let asked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: which == Chosen::Catalog,
            directories: which == Chosen::Files,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |form, cx| {
            if let Ok(Ok(Some(paths))) = asked.await {
                form.update(cx, |form, cx| form.path_chosen(which, &paths, cx))
                    .ok();
            }
        })
        // Detached: it only fills a field, and does nothing once the form
        // is gone.
        .detach();
    }

    fn path_chosen(&self, which: Chosen, paths: &[PathBuf], cx: &mut Context<Self>) {
        let Some(path) = paths.first() else {
            return;
        };
        let field = match which {
            Chosen::Catalog => &self.lake.path,
            Chosen::Files => &self.lake.files,
        };
        field.update(cx, |field, cx| field.set_text(&path.to_string_lossy(), cx));
    }

    /// What lists the lake's tables: the choice, over what it needs.
    pub(super) fn lists_row(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(TIGHT))
            .child(label(palette, "What lists its tables", None))
            .child(div().flex().child(segmented(
                palette,
                "lake-lists",
                [
                    (Lists::Postgres, "PostgreSQL", None),
                    (Lists::DuckDb, "A DuckDB file", None),
                    (Lists::Sqlite, "An SQLite file", None),
                ],
                self.lake.lists,
                cx,
                |form: &mut Self, lists, _, cx| {
                    form.lake.lists = lists;
                    form.edited(cx);
                },
            )))
    }

    /// The catalog's file, and what kind of company it can keep.
    pub(super) fn catalog_file(&self, body: Div, palette: &Palette, cx: &Context<Self>) -> Div {
        let what = if self.lake.lists == Lists::DuckDb {
            "One app at a time can have a DuckDB file open. For a team, PostgreSQL lists the tables for everyone at once."
        } else {
            "A few apps on this Mac can share an SQLite file. For a team, PostgreSQL lists the tables for everyone at once."
        };
        body.child(self.path_row("The catalog’s file", Chosen::Catalog, palette, cx))
            .child(note(palette, what))
    }

    /// The schema the lake's own tables are in, under the server's fields.
    pub(super) fn schema_row(&self, palette: &Palette) -> Div {
        row([
            (
                1.,
                labeled(
                    palette,
                    "Schema of the catalog",
                    Some("if not public"),
                    &self.lake.schema,
                    false,
                ),
            ),
            (1., div().into_any_element()),
        ])
    }

    fn path_row(
        &self,
        what: &'static str,
        which: Chosen,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let (id, field) = match which {
            Chosen::Catalog => ("choose-catalog", &self.lake.path),
            Chosen::Files => ("choose-files", &self.lake.files),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(TIGHT))
            .child(label(palette, what, None))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    // An entity handle is a cheap reference.
                    .child(div().flex_1().min_w_0().child(field.clone()))
                    .child(
                        Button::new(id, "Choose…")
                            .render(palette)
                            .on_click(cx.listener(move |_, _, _, cx| Self::choose_path(which, cx))),
                    ),
            )
    }

    /// How the lake's files are reached, and making a new one.
    pub(super) fn files_tab(&self, body: Div, palette: &Palette, cx: &Context<Self>) -> Div {
        let store = segmented(
            palette,
            "lake-store",
            [
                (None, "No key", None),
                (Some(ObjectStore::S3), "S3", None),
                (Some(ObjectStore::R2), "Cloudflare R2", None),
                (Some(ObjectStore::Gcs), "Google Cloud", None),
            ],
            self.lake.store,
            cx,
            |form: &mut Self, store, _, cx| {
                form.lake.store = store;
                form.edited(cx);
            },
        );
        let what = match self.lake.store {
            None => {
                "The catalog says where the files are. Files on this Mac, or in a bucket anyone may read, need no key."
            }
            Some(ObjectStore::S3) => {
                "Amazon S3, or any store that speaks its API, such as MinIO: give that one’s address as the endpoint, starting with http:// if it has no TLS."
            }
            Some(ObjectStore::R2) => "An R2 API token’s key, and the account it belongs to.",
            Some(ObjectStore::Gcs) => {
                "An HMAC key: in the Google Cloud console, Cloud Storage › Settings › Interoperability."
            }
        };
        body.child(
            div()
                .flex()
                .flex_col()
                .gap(px(TIGHT))
                .child(label(palette, "The key to its files", None))
                .child(div().flex().child(store)),
        )
        .children(self.lake.store.map(|_| {
            row([
                (
                    1.,
                    labeled(palette, "Key ID", None, &self.lake.key_id, false),
                ),
                (
                    1.,
                    labeled(palette, "Secret", None, &self.lake.key_secret, false),
                ),
            ])
        }))
        .children(self.store_place(palette))
        .child(note(palette, what))
        .child(self.new_lake(palette, cx))
    }

    /// Where the store is, for those that need saying.
    fn store_place(&self, palette: &Palette) -> Option<Div> {
        match self.lake.store? {
            ObjectStore::S3 => Some(row([
                (
                    1.,
                    labeled(palette, "Region", None, &self.lake.region, false),
                ),
                (
                    1.,
                    labeled(
                        palette,
                        "Endpoint",
                        Some("if not Amazon’s"),
                        &self.lake.endpoint,
                        false,
                    ),
                ),
            ])),
            ObjectStore::R2 => Some(row([
                (
                    1.,
                    labeled(palette, "Account ID", None, &self.lake.endpoint, false),
                ),
                (1., div().into_any_element()),
            ])),
            ObjectStore::Gcs => None,
        }
    }

    fn new_lake(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let make = self.lake.make;
        div()
            .flex()
            .flex_col()
            .gap(px(S3))
            .child(
                div()
                    .id("make-lake")
                    .flex()
                    .items_center()
                    .gap(px(TIGHT))
                    .small()
                    .cursor_pointer()
                    .child(check_box(make, palette))
                    .child("Make a new lake if there’s none there yet")
                    .on_click(cx.listener(|form, _, _, cx| {
                        form.lake.make = !form.lake.make;
                        form.edited(cx);
                    })),
            )
            .when(make, |d| {
                d.child(self.path_row("Keep its files in", Chosen::Files, palette, cx))
            })
    }

    /// The address's parts, for the chips under it.
    pub(super) fn lake_parts(&self, cx: &App) -> Vec<(&'static str, SharedString)> {
        let text =
            |field: &Entity<TextField>| SharedString::from(field.read(cx).text().trim().to_owned());
        let mut parts = match self.lake.lists {
            Lists::Postgres => vec![
                ("catalog", "PostgreSQL".into()),
                ("host", text(&self.host)),
                ("database", text(&self.database)),
                ("user", text(&self.user)),
            ],
            Lists::DuckDb => vec![("DuckDB file", text(&self.lake.path))],
            Lists::Sqlite => vec![("SQLite file", text(&self.lake.path))],
        };
        if let Some(store) = self.lake.store {
            parts.push(("files", store.display_name().into()));
        }
        parts.retain(|(_, value)| !value.is_empty());
        parts
    }

    /// Said under the address when its files still want their key.
    pub(super) fn key_wanted(&self, palette: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let store = self.lake.store?;
        let empty = self.lake.key_id.read(cx).text().trim().is_empty();
        empty.then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(S3))
                .child(
                    div()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child(format!("Its files are on {}.", store.display_name())),
                )
                .child(
                    Button::new("add-store-key", "Add the key")
                        .render(palette)
                        .on_click(cx.listener(|form, _, window, cx| {
                            form.tab = Tab::Files;
                            form.focus(window, cx);
                            cx.notify();
                        })),
                )
                .into_any_element()
        })
    }

    /// `SEQUELIZER_DEV_STORE=<s3|r2|gcs>,<key id>,<secret>[,<region>[,<endpoint>]]`
    /// and `SEQUELIZER_DEV_MAKE=<where its files go>`: types a lake's key,
    /// and asks for a new lake. For development, never in normal use.
    pub(super) fn drive_lake(&mut self, cx: &mut Context<Self>) {
        let fill = |field: &Entity<TextField>, value: Option<&str>, cx: &mut Context<Self>| {
            field.update(cx, |field, cx| {
                field.set_text(value.unwrap_or_default(), cx);
            });
        };
        if let Ok(spec) = std::env::var("SEQUELIZER_DEV_STORE") {
            let mut parts = spec.split(',');
            self.lake.store = parts.next().and_then(ObjectStore::from_key);
            fill(&self.lake.key_id, parts.next(), cx);
            fill(&self.lake.key_secret, parts.next(), cx);
            fill(&self.lake.region, parts.next(), cx);
            fill(&self.lake.endpoint, parts.next(), cx);
        }
        if let Ok(files) = std::env::var("SEQUELIZER_DEV_MAKE") {
            self.lake.make = true;
            fill(&self.lake.files, Some(&files), cx);
        }
    }

    pub(super) fn first_lake_field(&self) -> &Entity<TextField> {
        match (self.tab, self.lake.store) {
            (Tab::Files, Some(_)) => &self.lake.key_id,
            (Tab::Files, None) => &self.lake.files,
            _ => &self.lake.path,
        }
    }

    pub(super) fn new_store_secret(&self, cx: &App) -> Option<Box<str>> {
        let text = self.lake.key_secret.read(cx).text();
        (self.is_lake() && self.lake.store.is_some() && !text.is_empty()).then(|| text.into())
    }
}

/// What an address looks like, in the empty field.
pub(super) const fn address_hint(engine: Engine) -> &'static str {
    match engine {
        Engine::DuckLake => "ducklake:postgres:host=… dbname=…",
        _ => "postgres://user@host:5432/database",
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::lake::ObjectStore;

    use super::{at_home, store_of};

    #[test]
    fn a_store_is_told_by_how_its_files_are_written() {
        assert_eq!(store_of("s3://lake/shop/"), Some(ObjectStore::S3));
        assert_eq!(store_of("R2://lake/"), Some(ObjectStore::R2));
        assert_eq!(store_of("gs://lake/"), Some(ObjectStore::Gcs));
        assert_eq!(store_of("/data/lake/"), None);
        assert_eq!(store_of("https://files.example.com/"), None);
    }

    #[test]
    fn home_is_only_a_leading_tilde() {
        assert_eq!(&*at_home("/a/~/b"), "/a/~/b");
        assert!(!at_home("~/lakes/x").starts_with('~'));
    }
}
