//! What the form asks for a lake: what lists its tables (a PostgreSQL
//! database, or a file), and where a new one would keep its files. A
//! `ducklake:` address, or the whole `ATTACH`, is read into the same
//! fields.

use std::path::PathBuf;

use gpui::{
    App, Context, Div, Entity, IntoElement, ParentElement as _, SharedString, Styled as _, div,
    prelude::*, px,
};
use sequelizer_engine::Engine;
use sequelizer_engine::lake::{LakeCatalog, LakePlace};
use sequelizer_engine::storage::ObjectStore;
use sequelizer_lake::{Pasted, PastedCatalog};
use sequelizer_store::SavedConnection;
use sequelizer_turso::Address;

use super::form::{Form, plain};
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
    pub(super) path: Entity<TextField>,
    /// The PostgreSQL schema the lake's own tables are in.
    schema: Entity<TextField>,
    /// Make a new lake where there is none.
    make: bool,
    /// Where a new one keeps its files.
    files: Entity<TextField>,
}

impl LakeFields {
    pub(super) fn new(saved: Option<&SavedConnection>, cx: &mut App) -> Self {
        let place = saved.and_then(|saved| saved.lake.as_ref());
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
            make: false,
            files: plain("", "s3://bucket/shop/", cx),
        }
    }

    /// Its text fields, for the form to listen to.
    pub(super) const fn fields(&self) -> [&Entity<TextField>; 3] {
        [&self.path, &self.schema, &self.files]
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
            Lists::Sqlite => LakeCatalog::Sqlite {
                path: here_only(path()?)?,
            },
        };
        let make = if self.make {
            let files = text(&self.files)
                .ok_or("Fill in where the new lake keeps its files, under Files.")?;
            Some(at_home(&files))
        } else {
            None
        };
        Ok(LakeTarget {
            place: LakePlace { catalog },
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
pub(super) fn at_home(path: &str) -> Box<str> {
    match (path.strip_prefix("~/"), std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest).to_string_lossy().into(),
        _ => path.into(),
    }
}

/// `path`, unless it is in a store, where `SQLite` can't read.
pub(super) fn here_only(path: Box<str>) -> Result<Box<str>, Box<str>> {
    if ObjectStore::of(&path).is_some() {
        return Err("An SQLite file opens only from this Mac. Download it first.".into());
    }
    Ok(path)
}

impl Form {
    /// Whether it is a lake that is typed.
    pub(super) fn is_lake(&self) -> bool {
        self.engine == Engine::DuckLake
    }

    /// Whether it, or a lake's catalog, is a file: no server, login or
    /// encryption.
    pub(super) fn is_file(&self) -> bool {
        self.is_one_place() || (self.is_lake() && self.lake.lists != Lists::Postgres)
    }

    /// The engine, picked from its chip.
    pub(super) fn pick_engine(&mut self, engine: Engine, cx: &mut Context<Self>) {
        if self.engine != engine {
            self.engine = engine;
            self.url.update(cx, |field, cx| {
                field.set_placeholder(address_hint(engine));
                cx.notify();
            });
            self.port.update(cx, |field, cx| {
                field.set_placeholder(engine.default_port().to_string());
                cx.notify();
            });
            self.database.update(cx, |field, cx| {
                field.set_placeholder(engine.usual_database().unwrap_or_default());
                cx.notify();
            });
            self.file_hint(cx);
            self.edited(cx);
        }
        cx.notify();
    }

    /// What it would be called: its database, or its file's name.
    pub(super) fn called<'a>(&'a self, cx: &'a App) -> &'a str {
        if self.engine.takes_token() {
            return Address::name_in(self.file.text(cx));
        }
        if self.is_one_place() {
            return sequelizer_engine::lake::name_of(self.file.text(cx));
        }
        match self.lake.file(cx) {
            Some(path) if self.is_lake() => sequelizer_engine::lake::name_of(path),
            _ => self.database_or_usual(cx),
        }
    }

    /// Whether what a lake needs is there.
    pub(super) fn lake_filled(&self, cx: &App) -> bool {
        let has = |field: &Entity<TextField>| !field.read(cx).text().trim().is_empty();
        (!self.is_file() || has(&self.lake.path)) && (!self.lake.make || has(&self.lake.files))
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
        if let Some(schema) = pasted.schema {
            fill(&self.lake.schema, &schema, cx);
        }
        if let Some(files) = pasted.data_path {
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

    /// The schema the lake turned out to be in.
    pub(super) fn lake_in(&mut self, schema: &str, cx: &mut Context<Self>) {
        self.lake
            .schema
            .update(cx, |field, cx| field.set_text(schema, cx));
        self.edited(cx);
    }

    /// Make a new lake, asked where there is none: where its files go is
    /// asked next.
    pub(super) fn make_new_lake(&mut self, cx: &mut Context<Self>) {
        self.lake.make = true;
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
        div().flex().child(segmented(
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
        ))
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
    pub(super) fn files_part(&self, body: Div, palette: &Palette, cx: &Context<Self>) -> Div {
        const NONE: &str = "The catalog says where the files are. Files on this Mac, or in a bucket anyone may read, need no key.";
        self.store_part(body, NONE, palette, cx)
            .child(self.new_lake(palette, cx))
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
        parts.extend(self.store.said().map(|store| ("files", store)));
        parts.retain(|(_, value)| !value.is_empty());
        parts
    }

    /// `SEQUELIZER_DEV_MAKE=<where its files go>`: asks for a new lake.
    /// For development, never in normal use.
    pub(super) fn drive_lake(&mut self, cx: &mut Context<Self>) {
        if let Ok(files) = crate::switches::var("SEQUELIZER_DEV_MAKE") {
            self.lake.make = true;
            self.lake
                .files
                .update(cx, |field, cx| field.set_text(&files, cx));
        }
    }

    /// Where the files are, as far as it is typed, to know their store by.
    pub(super) fn files_at(&self, cx: &App) -> Box<str> {
        let of = |field: &Entity<TextField>| -> Box<str> { field.read(cx).text().trim().into() };
        if self.is_one_place() {
            return of(&self.file.path);
        }
        let files = of(&self.lake.files);
        match self.lake.file(cx) {
            Some(path) if files.is_empty() => path.into(),
            _ => files,
        }
    }
}

/// What an address looks like, in the empty field.
pub(super) const fn address_hint(engine: Engine) -> &'static str {
    match engine {
        Engine::DuckLake => "ducklake:postgres:host=… dbname=…",
        Engine::MySql => "mysql://user@host:3306/database",
        Engine::MariaDb => "mariadb://user@host:3306/database",
        _ => "postgres://user@host:5432/database",
    }
}

#[cfg(test)]
mod tests {
    use super::{at_home, here_only};

    #[test]
    fn a_file_in_a_store_is_not_sqlites() {
        assert!(here_only("s3://b/a.sqlite".into()).is_err());
        assert!(here_only("/data/a.sqlite".into()).is_ok());
    }

    #[test]
    fn home_is_only_a_leading_tilde() {
        assert_eq!(&*at_home("/a/~/b"), "/a/~/b");
        assert!(!at_home("~/lakes/x").starts_with('~'));
    }
}
