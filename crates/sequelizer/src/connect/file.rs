//! What the form asks for an engine that keeps a database in one file:
//! which file, and nothing else. A new one is made only when asked for.

use gpui::{
    App, Context, Div, Entity, ParentElement as _, SharedString, Styled as _, div, prelude::*, px,
    rgb,
};
use sequelizer_engine::Engine;
use sequelizer_engine::storage::ObjectStore;
use sequelizer_store::SavedConnection;

use super::form::{Form, plain};
use super::form_view::{check_box, label, note, part};
use super::lake::{at_home, here_only};
use super::token::{self, token_address};
use crate::db::FileTarget;
use crate::field::TextField;
use crate::theme::Palette;
use crate::theme::size::{S2, S3, TIGHT};
use crate::theme::ty::Type as _;
use crate::ui::Button;

pub(super) struct FileFields {
    pub(super) path: Entity<TextField>,
    /// Make a new database where there is none.
    make: bool,
    /// What was typed in another field moved the form on to this one,
    /// which has yet to take the keyboard.
    pub(super) wants_keyboard: bool,
}

impl FileFields {
    pub(super) fn new(saved: Option<&SavedConnection>, engine: Engine, cx: &mut App) -> Self {
        let path = saved.and_then(|saved| saved.file.as_deref());
        Self {
            path: plain(path.unwrap_or_default(), hint(engine), cx),
            make: false,
            wants_keyboard: false,
        }
    }

    pub(super) fn text<'a>(&self, cx: &'a App) -> &'a str {
        self.path.read(cx).text().trim()
    }
}

/// What a path to one looks like, in the empty field.
const fn hint(engine: Engine) -> &'static str {
    match engine {
        Engine::DuckDb => "~/data/shop.duckdb, or s3://bucket/shop.duckdb",
        Engine::Sqlite => "~/data/shop.sqlite",
        Engine::Turso => token::HINT,
        _ => "",
    }
}

/// The engine and the file, or the address of its own, that `text` names, where it says so itself:
/// `duckdb:shop.duckdb`, or a file by its name's ending (`.db` is most
/// often SQLite's; one that isn't says so once it is opened).
pub(super) fn file_address(text: &str) -> Option<(Engine, &str)> {
    let named = Engine::ALL
        .into_iter()
        .filter(|engine| engine.is_file())
        .find_map(|engine| {
            let rest = text.strip_prefix(engine.url_scheme())?.strip_prefix(':')?;
            Some((engine, rest.strip_prefix("//").unwrap_or(rest)))
        });
    let by_ending = || {
        let (_, ending) = text.rsplit_once('.')?;
        // Only DuckDB reads one in a store.
        let is_far = ObjectStore::of(text).is_some();
        let is_path = !text.contains("://") && !text.contains(['=', '@']);
        match ending.to_ascii_lowercase().as_str() {
            "duckdb" | "ddb" | "db" if is_far => Some((Engine::DuckDb, text)),
            "duckdb" | "ddb" if is_path => Some((Engine::DuckDb, text)),
            "sqlite" | "sqlite3" | "db" | "db3" if is_path => Some((Engine::Sqlite, text)),
            _ => None,
        }
    };
    named
        .or_else(by_ending)
        .filter(|(_, path)| !path.is_empty())
        .or_else(|| token_address(text))
}

impl Form {
    /// Whether a database of the engine picked is one file, or at one
    /// address: a single place to say.
    pub(super) const fn is_one_place(&self) -> bool {
        self.engine.is_file() || self.engine.takes_token()
    }

    /// The file typed, or what is missing.
    pub(super) fn file_target(&self, cx: &App) -> Result<Option<FileTarget>, Box<str>> {
        if !self.is_one_place() {
            return Ok(None);
        }
        if self.engine.takes_token() {
            return Ok(Some(FileTarget {
                engine: self.engine,
                make: false,
                path: self.address_typed(cx)?,
            }));
        }
        match self.file.text(cx) {
            "" => Err("Choose the database’s file.".into()),
            path => {
                let path = at_home(path);
                Ok(Some(FileTarget {
                    engine: self.engine,
                    make: self.file.make && !self.is_far(cx),
                    path: if self.engine.reads_stores() {
                        path
                    } else {
                        here_only(path)?
                    },
                }))
            }
        }
    }

    /// Whether the file typed is in a store, not on this Mac.
    fn is_far(&self, cx: &App) -> bool {
        ObjectStore::of(self.file.text(cx)).is_some()
    }

    pub(super) fn file_hint(&self, cx: &mut Context<Self>) {
        let hint = hint(self.engine);
        self.file.path.update(cx, |field, cx| {
            field.set_placeholder(hint);
            cx.notify();
        });
    }

    /// Make a new one, asked where there is none.
    pub(super) fn make_new_file(&mut self, cx: &mut Context<Self>) {
        self.file.make = true;
        self.edited(cx);
    }

    /// Opens the system's panel to choose the file.
    pub(super) fn choose_database(cx: &Context<Self>) {
        let asked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |form, cx| {
            if let Ok(Ok(Some(paths))) = asked.await
                && let Some(path) = paths.first()
            {
                form.update(cx, |form, cx| {
                    let path = path.to_string_lossy();
                    form.file
                        .path
                        .update(cx, |field, cx| field.set_text(&path, cx));
                })
                .ok();
            }
        })
        // Detached: it only fills the field, and does nothing once the
        // form is gone.
        .detach();
    }

    /// Where the file is, and how files in a store are reached.
    pub(super) fn file_part(&self, body: Div, palette: &Palette, cx: &Context<Self>) -> Div {
        let make = self.file.make;
        let far = self.is_far(cx);
        let name = self.engine.display_name();
        let choose = Button::new("choose-database", "Choose…")
            .render(palette)
            .on_click(cx.listener(|_, _, _, cx| Self::choose_database(cx)));
        let company = if far {
            Some("It is read where it is: DuckDB doesn’t change a database that is in a store.")
        } else {
            company(self.engine)
        };
        let body = body.child(
            div()
                .flex()
                .flex_col()
                .gap(px(TIGHT))
                .child(label(palette, "Database file", None))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        // An entity handle is a cheap reference.
                        .child(div().flex_1().min_w_0().child(self.file.path.clone()))
                        .child(choose),
                ),
        );
        let make_one = div()
            .id("make-database")
            .flex()
            .items_center()
            .gap(px(TIGHT))
            .small()
            .cursor_pointer()
            .child(check_box(make, palette))
            .child("Make a new one if there’s none there yet")
            .on_click(cx.listener(|form, _, _, cx| {
                form.file.make = !form.file.make;
                form.edited(cx);
            }));
        let body = body
            .when(!far, |d| d.child(make_one))
            .children(company.map(|words| note(palette, words)))
            .debug_selector(move || format!("{name} file"));
        if !self.engine.reads_stores() {
            return body.gap(px(S3));
        }
        let body = body
            .child(div().h(px(1.)).bg(rgb(palette.line)))
            .child(part(
                "Files in a store",
                "The database itself, or files its queries read",
                palette,
            ));
        self.store_part(body, NO_KEY, palette, cx)
    }

    /// The label of the button that makes one where there was none.
    pub(super) fn make_file_words(&self) -> SharedString {
        format!("Make a new {} database", self.engine.display_name()).into()
    }
}

/// What is said where no key is needed.
const NO_KEY: &str = "Files on this Mac, or anyone may read, need no key. With one, queries can also read what is in the store, such as FROM 's3://bucket/orders/*.parquet'.";

/// Who else can have the file open meanwhile.
const fn company(engine: Engine) -> Option<&'static str> {
    match engine {
        Engine::DuckDb => Some(
            "One app at a time can have a DuckDB file open. Close it here before another app writes to it.",
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::Engine;

    use super::file_address;

    #[test]
    fn a_file_says_what_it_is_and_nothing_else_does() {
        let duck = |path| Some((Engine::DuckDb, path));
        assert_eq!(file_address("duckdb:shop.db"), duck("shop.db"));
        assert_eq!(
            file_address("duckdb:///data/shop.db"),
            duck("/data/shop.db")
        );
        assert_eq!(
            file_address("~/data/Shop.DuckDB"),
            duck("~/data/Shop.DuckDB")
        );
        let lite = |path| Some((Engine::Sqlite, path));
        assert_eq!(file_address("sqlite:shop"), lite("shop"));
        assert_eq!(file_address("sqlite:///data/shop"), lite("/data/shop"));
        assert_eq!(file_address("./app.SQLite3"), lite("./app.SQLite3"));
        assert_eq!(file_address("/var/app.db"), lite("/var/app.db"));
        assert_eq!(file_address("host=x dbname=a.db"), None);
        assert_eq!(file_address("postgres://a@b/shop.db"), None);
        assert_eq!(
            file_address("s3://lake/shop.duckdb"),
            duck("s3://lake/shop.duckdb")
        );
        assert_eq!(
            file_address("duckdb:https://files.example.com/shop?v=2"),
            duck("https://files.example.com/shop?v=2")
        );
        // SQLite has no way to read one there.
        assert_eq!(file_address("gs://b/app.db"), duck("gs://b/app.db"));
        assert_eq!(file_address("https://example.com/app.sqlite"), None);
        assert_eq!(file_address("duckdb:"), None);
        assert_eq!(file_address("postgres://a@b/shop.duckdb"), None);
        assert_eq!(file_address("host=x dbname=a.duckdb"), None);
        assert_eq!(file_address("orders.internal"), None);
    }
}
