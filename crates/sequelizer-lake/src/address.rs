//! Where a lake is: the catalog that lists its tables, the storage that
//! holds their files, and what opens each.

use std::fmt;

use crate::sql::{literal, name};

/// Everything needed to open a lake, borrowed for as long as that takes.
#[derive(Clone, Copy)]
pub struct Address<'a> {
    pub catalog: Catalog<'a>,
    pub storage: Storage<'a>,
}

/// The database that lists a lake's schemas, tables, files and snapshots.
#[derive(Clone, Copy)]
pub enum Catalog<'a> {
    /// A PostgreSQL database: many people at once.
    Postgres {
        host: &'a str,
        port: u16,
        user: &'a str,
        password: Option<&'a str>,
        database: &'a str,
        /// libpq's word for it: `prefer`, `require`, `verify-full`…
        ssl_mode: &'a str,
        /// A CA file `ssl_mode` checks the server against.
        ca_file: Option<&'a str>,
        /// The schema the lake's own tables are in, when not `public`.
        schema: Option<&'a str>,
    },
    /// A `DuckDB` file: one program at a time.
    DuckDb { path: &'a str },
    /// An `SQLite` file: a few programs on one computer.
    Sqlite { path: &'a str },
}

/// How the lake's files are reached. Where they are, the catalog says.
#[derive(Clone, Copy)]
pub enum Storage<'a> {
    /// Files on this computer, or a store anyone may read.
    Plain,
    /// S3 or a store that speaks its API, Cloudflare's and Google's among
    /// them.
    Keys(Keys<'a>),
}

/// Keys to a store of objects.
#[derive(Clone, Copy)]
pub struct Keys<'a> {
    pub kind: Store,
    pub id: &'a str,
    pub secret: &'a str,
    pub session: Option<&'a str>,
    pub region: Option<&'a str>,
    /// `host[:port]` of a store that isn't Amazon's; with `http://` one
    /// without TLS.
    pub endpoint: Option<&'a str>,
}

/// Whose store it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Store {
    /// Amazon S3, or `MinIO`, Ceph and others by their endpoint.
    S3,
    /// Cloudflare R2: the endpoint is the account's id.
    R2,
    /// Google Cloud Storage, with its HMAC keys.
    Gcs,
}

impl Store {
    pub const ALL: [Self; 3] = [Self::S3, Self::R2, Self::Gcs];

    /// `DuckDB`'s word for its kind of secret.
    const fn kind(self) -> &'static str {
        match self {
            Self::S3 => "s3",
            Self::R2 => "r2",
            Self::Gcs => "gcs",
        }
    }
}

/// Says where, never with what.
impl fmt::Debug for Address<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a lake listed in {:?}, {:?}", self.catalog, self.storage)
    }
}

impl fmt::Debug for Catalog<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Postgres {
                host,
                port,
                database,
                ..
            } => write!(f, "PostgreSQL {database} on {host}:{port}"),
            Self::DuckDb { path } | Self::Sqlite { path } => f.write_str(path),
        }
    }
}

impl fmt::Debug for Storage<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Plain => f.write_str("without keys"),
            Self::Keys(keys) => write!(f, "with {} keys", keys.kind.kind()),
        }
    }
}

impl fmt::Debug for Keys<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} keys", self.kind.kind())
    }
}

/// The names secrets are made under. They last as long as the session:
/// `DuckDB` would write kept ones to a file, unencrypted.
const STORAGE_SECRET: &str = "sequelizer_storage";
const CATALOG_SECRET: &str = "sequelizer_catalog";

impl Keys<'_> {
    /// The statement that lets the session use them.
    pub(crate) fn secret(&self) -> String {
        let mut parts = vec![
            format!("TYPE {}", self.kind.kind()),
            format!("KEY_ID {}", literal(self.id)),
            format!("SECRET {}", literal(self.secret)),
        ];
        if let Some(session) = self.session {
            parts.push(format!("SESSION_TOKEN {}", literal(session)));
        }
        if let Some(region) = self.region {
            parts.push(format!("REGION {}", literal(region)));
        }
        match (self.kind, self.endpoint) {
            (Store::R2, Some(account)) => parts.push(format!("ACCOUNT_ID {}", literal(account))),
            (_, Some(endpoint)) => {
                let (host, tls) = match endpoint.split_once("://") {
                    Some((scheme, host)) => (host, !scheme.eq_ignore_ascii_case("http")),
                    None => (endpoint, true),
                };
                parts.push(format!("ENDPOINT {}", literal(host.trim_end_matches('/'))));
                parts.push(format!("USE_SSL {tls}"));
                // One name for every bucket: a store of one's own seldom has
                // a host name for each.
                parts.push("URL_STYLE 'path'".to_owned());
            }
            (_, None) => {}
        }
        format!(
            "CREATE TEMPORARY SECRET {STORAGE_SECRET} ({})",
            parts.join(", ")
        )
    }
}

/// How the lake is attached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Attach {
    pub read_only: bool,
}

impl Catalog<'_> {
    /// The statement that lets the session sign in to it, when it must.
    pub(crate) fn secret(&self) -> Option<String> {
        let Self::Postgres {
            host,
            port,
            user,
            password,
            database,
            ..
        } = self
        else {
            return None;
        };
        let password = password.map_or_else(String::new, |p| format!(", PASSWORD {}", literal(p)));
        Some(format!(
            "CREATE TEMPORARY SECRET {CATALOG_SECRET} (TYPE postgres, HOST {}, PORT {port}, \
             USER {}, DATABASE {}{password})",
            literal(host),
            literal(user),
            literal(database),
        ))
    }

    /// The statement that attaches the lake as `alias`. It never makes a
    /// lake where there is none, and never changes an older one's format:
    /// `DuckLake` does the first unless told not to, and other programs
    /// would be locked out by the second.
    pub(crate) fn attach(&self, alias: &str, how: Attach) -> String {
        let mut options = vec![
            "CREATE_IF_NOT_EXISTS false".to_owned(),
            "AUTOMATIC_MIGRATION false".to_owned(),
        ];
        if how.read_only {
            options.push("READ_ONLY".to_owned());
        }
        let path = match self {
            Self::Postgres {
                ssl_mode,
                ca_file,
                schema,
                ..
            } => {
                options.push(format!("META_SECRET {}", literal(CATALOG_SECRET)));
                if let Some(schema) = schema {
                    options.push(format!("METADATA_SCHEMA {}", literal(schema)));
                }
                let ca = ca_file.map_or_else(String::new, |file| {
                    format!(" sslrootcert={}", conninfo(file))
                });
                format!(
                    "postgres:sslmode={}{ca} connect_timeout=10",
                    conninfo(ssl_mode)
                )
            }
            Self::Sqlite { path } => format!("sqlite:{path}"),
            Self::DuckDb { path } => (*path).to_owned(),
        };
        format!(
            "ATTACH {} AS {} ({})",
            literal(&format!("ducklake:{path}")),
            name(alias),
            options.join(", ")
        )
    }

    /// Where the lake's own tables are, once attached as `alias`: they are
    /// listed nowhere, but read by name.
    pub(crate) fn own_tables(&self, alias: &str) -> String {
        let database = name(&format!("__ducklake_metadata_{alias}"));
        match self {
            Self::Postgres {
                schema: Some(schema),
                ..
            } => format!("{database}.{}", name(schema)),
            _ => database,
        }
    }

    /// `DuckDB` leaves an empty file where it looked for one that isn't
    /// there, so a file is looked for first.
    pub(crate) fn must_exist(&self) -> crate::Result<()> {
        match self {
            Self::Postgres { .. } => Ok(()),
            Self::DuckDb { path } | Self::Sqlite { path } => {
                if std::path::Path::new(path).is_file() {
                    Ok(())
                } else {
                    Err(crate::Error::Unexpected(
                        format!("there is no file at {path}").into(),
                    ))
                }
            }
        }
    }

    /// What people would call the lake: its database's name, or its
    /// file's without what follows the dot.
    #[must_use]
    pub fn lake_name(&self) -> &str {
        match self {
            Self::Postgres { database, .. } => database,
            Self::DuckDb { path } | Self::Sqlite { path } => {
                let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
                file.split_once('.').map_or(file, |(stem, _)| stem)
            }
        }
    }
}

/// A value of libpq's `key=value` words.
fn conninfo(value: &str) -> String {
    format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// What a session calls the lake: its own name, unless `DuckDB` already
/// means something by it.
pub(crate) fn alias(lake: &str) -> String {
    match lake {
        "" => "lake".to_owned(),
        "memory" | "system" | "temp" | "main" | "pg_catalog" | "information_schema" => {
            format!("{lake}_lake")
        }
        lake => lake.to_owned(),
    }
}

/// An address read from what a person pasted: `DuckLake`'s own way of
/// writing one, alone or in the `ATTACH` statement it came in. Secrets in
/// it are read too, so they can move to where secrets are kept.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Pasted {
    pub catalog: Option<PastedCatalog>,
    /// Where the files are, when it says.
    pub data_path: Option<String>,
    /// The name after `AS`.
    pub alias: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub enum PastedCatalog {
    /// libpq's words: `host`, `port`, `user`, `password`, `dbname`…
    Postgres(Vec<(String, String)>),
    DuckDb(String),
    Sqlite(String),
}

/// Never the words themselves: a password may be among them.
impl fmt::Debug for PastedCatalog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Postgres(words) => write!(f, "PostgreSQL, {} words", words.len()),
            Self::DuckDb(path) => write!(f, "DuckDB file {path}"),
            Self::Sqlite(path) => write!(f, "SQLite file {path}"),
        }
    }
}

impl fmt::Debug for Pasted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}, files in {:?}", self.catalog, self.data_path)
    }
}

/// Reads `text` as a lake's address: `ducklake:postgres:host=… dbname=…`,
/// `ducklake:sqlite:/path`, `ducklake:/path/shop.ducklake`, with or
/// without the `ATTACH … (DATA_PATH '…')` around it. `None` when it isn't
/// one.
#[must_use]
pub fn read_address(text: &str) -> Option<Pasted> {
    let text = text.trim();
    let is_attach = crate::sql::first_word(text) == "ATTACH";
    let (address, rest) = if is_attach {
        quoted_at(text, text.find('\'')?)?
    } else {
        (text.trim_matches(['\'', '"']).to_owned(), "")
    };
    let catalog = strip_prefix_any_case(&address, "ducklake:")?;
    let catalog = if let Some(words) = strip_prefix_any_case(catalog, "postgres:")
        .or_else(|| strip_prefix_any_case(catalog, "postgresql:"))
        // A URL keeps its scheme.
        .filter(|words| !words.starts_with("//"))
    {
        PastedCatalog::Postgres(words_of(words))
    } else if catalog.starts_with("postgres://") || catalog.starts_with("postgresql://") {
        PastedCatalog::Postgres(vec![("url".to_owned(), catalog.to_owned())])
    } else if let Some(path) = strip_prefix_any_case(catalog, "sqlite:") {
        PastedCatalog::Sqlite(path.to_owned())
    } else {
        let path = strip_prefix_any_case(catalog, "duckdb:").unwrap_or(catalog);
        PastedCatalog::DuckDb(path.to_owned())
    };
    let upper = rest.to_ascii_uppercase();
    let data_path = upper
        .find("DATA_PATH")
        .and_then(|at| rest.get(at..)?.find('\'').map(|quote| at + quote))
        .and_then(|at| Some(quoted_at(rest, at)?.0));
    let alias = rest
        .split_whitespace()
        .skip_while(|word| !word.eq_ignore_ascii_case("as"))
        .nth(1)
        .map(|word| word.trim_matches(['"', ';', '(', ')']).to_owned())
        .filter(|word| !word.is_empty());
    Some(Pasted {
        catalog: Some(catalog).filter(|catalog| match catalog {
            PastedCatalog::Postgres(_) => true,
            PastedCatalog::DuckDb(path) | PastedCatalog::Sqlite(path) => !path.is_empty(),
        }),
        data_path,
        alias,
    })
}

fn strip_prefix_any_case<'t>(text: &'t str, prefix: &str) -> Option<&'t str> {
    text.get(..prefix.len())?
        .eq_ignore_ascii_case(prefix)
        .then(|| text.get(prefix.len()..))?
}

/// The string literal that starts at `at`, and what follows it.
fn quoted_at(text: &str, at: usize) -> Option<(String, &str)> {
    let mut rest = text.get(at..)?.strip_prefix('\'')?;
    let mut value = String::new();
    loop {
        let end = rest.find('\'')?;
        value.push_str(rest.get(..end)?);
        rest = rest.get(end + 1..)?;
        match rest.strip_prefix('\'') {
            Some(after) => {
                value.push('\'');
                rest = after;
            }
            None => return Some((value, rest)),
        }
    }
}

/// libpq's `key=value` words, a value with spaces in quotes.
fn words_of(text: &str) -> Vec<(String, String)> {
    let mut words = Vec::new();
    let mut rest = text.trim_start();
    while let Some((key, after)) = rest.split_once('=') {
        let after = after.trim_start();
        let (value, remaining) = match after.strip_prefix('\'') {
            Some(inside) => inside.split_once('\'').unwrap_or((inside, "")),
            None => after.split_once(char::is_whitespace).unwrap_or((after, "")),
        };
        words.push((key.trim().to_ascii_lowercase(), value.to_owned()));
        rest = remaining.trim_start();
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    const POSTGRES: Catalog<'_> = Catalog::Postgres {
        host: "db.example.com",
        port: 5432,
        user: "app",
        password: Some("it's"),
        database: "shop",
        ssl_mode: "require",
        ca_file: None,
        schema: Some("lake"),
    };

    #[test]
    fn a_lake_is_never_made_or_changed_by_opening_it() {
        for catalog in [
            POSTGRES,
            Catalog::DuckDb {
                path: "/a/shop.ducklake",
            },
            Catalog::Sqlite {
                path: "/a/shop.sqlite",
            },
        ] {
            let sql = catalog.attach("shop", Attach { read_only: false });
            assert!(sql.contains("CREATE_IF_NOT_EXISTS false"), "{sql}");
            assert!(sql.contains("AUTOMATIC_MIGRATION false"), "{sql}");
            assert!(!sql.contains("READ_ONLY"), "{sql}");
        }
    }

    #[test]
    fn a_password_goes_in_the_secret_and_nowhere_else() {
        let secret = POSTGRES.secret().unwrap();
        assert!(secret.contains("PASSWORD 'it''s'"), "{secret}");
        let attach = POSTGRES.attach("shop", Attach { read_only: true });
        assert!(!attach.contains("it"), "{attach}");
        assert!(attach.contains("READ_ONLY"), "{attach}");
        assert!(attach.contains("METADATA_SCHEMA 'lake'"), "{attach}");
        let address = Address {
            catalog: POSTGRES,
            storage: Storage::Plain,
        };
        assert_eq!(
            format!("{address:?}"),
            "a lake listed in PostgreSQL shop on db.example.com:5432, without keys"
        );
    }

    #[test]
    fn a_store_of_ones_own_is_reached_by_its_endpoint() {
        let keys = Keys {
            kind: Store::S3,
            id: "id",
            secret: "s",
            session: None,
            region: Some("us-east-1"),
            endpoint: Some("http://127.0.0.1:9000/"),
        };
        let sql = keys.secret();
        assert!(
            sql.contains("ENDPOINT '127.0.0.1:9000', USE_SSL false"),
            "{sql}"
        );
        assert!(sql.contains("URL_STYLE 'path'"), "{sql}");
        assert!(sql.starts_with("CREATE TEMPORARY SECRET"), "{sql}");
        let amazon = Keys {
            endpoint: None,
            ..keys
        }
        .secret();
        assert!(!amazon.contains("ENDPOINT") && !amazon.contains("URL_STYLE"));
        let r2 = Keys {
            kind: Store::R2,
            endpoint: Some("abc123"),
            region: None,
            ..keys
        };
        assert!(r2.secret().contains("ACCOUNT_ID 'abc123'"));
        assert_eq!(format!("{keys:?}"), "s3 keys");
    }

    #[test]
    fn an_attach_statement_is_read_whole() {
        let read = read_address(
            "ATTACH 'ducklake:postgres:dbname=shop host=db.example.com user=app password=''p w''' \
             AS lake (DATA_PATH 's3://bucket/shop/');",
        )
        .unwrap();
        let Some(PastedCatalog::Postgres(words)) = read.catalog else {
            panic!("a PostgreSQL catalog");
        };
        let get = |key: &str| {
            words
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("dbname"), Some("shop"));
        assert_eq!(get("host"), Some("db.example.com"));
        assert_eq!(get("password"), Some("p w"));
        assert_eq!(read.data_path.as_deref(), Some("s3://bucket/shop/"));
        assert_eq!(read.alias.as_deref(), Some("lake"));
    }

    #[test]
    fn a_bare_address_is_read_and_anything_else_is_not() {
        let file = |text: &str| read_address(text).and_then(|read| read.catalog);
        assert_eq!(
            file("ducklake:/data/shop.ducklake"),
            Some(PastedCatalog::DuckDb("/data/shop.ducklake".to_owned()))
        );
        assert_eq!(
            file("DuckLake:sqlite:meta.sqlite"),
            Some(PastedCatalog::Sqlite("meta.sqlite".to_owned()))
        );
        assert_eq!(file("postgres://a@b/c"), None);
        assert_eq!(file("ducklake:"), None);
        assert_eq!(file("ATTACH 'x.db'"), None);
        assert_eq!(file("ATTACH 'never ends"), None);
    }

    #[test]
    fn a_lake_is_called_by_its_name() {
        assert_eq!(POSTGRES.lake_name(), "shop");
        assert_eq!(
            Catalog::DuckDb {
                path: "/a/b/shop.ducklake"
            }
            .lake_name(),
            "shop"
        );
        assert_eq!(alias("memory"), "memory_lake");
        assert_eq!(alias(""), "lake");
        assert_eq!(alias("shop"), "shop");
    }

    #[test]
    fn a_pasted_password_is_never_printed() {
        let read = read_address("ducklake:postgres:host=h password=hunter2").unwrap();
        assert!(!format!("{read:?}").contains("hunter2"));
    }
}
