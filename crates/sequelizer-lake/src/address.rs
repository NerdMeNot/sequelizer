//! Where a lake is: the catalog that lists its tables, the storage that
//! holds their files, and what opens each.

use std::fmt;

use sequelizer_engine::lake::name_of;
pub use sequelizer_engine::storage::ObjectStore as Store;
use sequelizer_engine::storage::{SignIn, StoreKeys};

use crate::Opening;
use crate::listed::Listed;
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

/// What signs in to a store of files, as it is now: a profile's keys, and
/// Azure's token, are only good for a while.
#[derive(Clone, Copy)]
pub struct Keys<'a> {
    pub to: &'a StoreKeys,
    pub id: &'a str,
    /// The key's secret, the token or the connection string.
    pub secret: &'a str,
    pub session: Option<&'a str>,
    pub region: Option<&'a str>,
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
            Self::Keys(keys) => write!(f, "with {keys:?}"),
        }
    }
}

impl fmt::Debug for Keys<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} keys", self.to.store.key())
    }
}

/// The names secrets are made under. They last as long as the session:
/// `DuckDB` would write kept ones to a file, unencrypted.
const STORAGE_SECRET: &str = "sequelizer_storage";
const CATALOG_SECRET: &str = "sequelizer_catalog";

/// The catalog's own database, attached to look for a lake in it.
pub(crate) const LOOKED: &str = "sequelizer_looked";

impl Keys<'_> {
    /// The statement that lets the session use them, in place of any it
    /// had.
    pub(crate) fn sign_in(&self) -> String {
        let parts = match self.to.store {
            Store::S3 | Store::R2 | Store::Gcs => self.of_s3(),
            Store::Azure => self.of_azure(),
            // Only that address is ever sent the token.
            Store::Web => {
                let to = self.to.endpoint.as_deref().unwrap_or_default();
                vec![
                    "TYPE http".to_owned(),
                    format!("BEARER_TOKEN {}", literal(self.secret)),
                    format!(
                        "SCOPE {}",
                        literal(&format!("{}/", to.trim_end_matches('/')))
                    ),
                ]
            }
        };
        format!(
            "CREATE OR REPLACE TEMPORARY SECRET {STORAGE_SECRET} ({})",
            parts.join(", ")
        )
    }

    /// S3's words, which R2 and Google Cloud take too.
    fn of_s3(&self) -> Vec<String> {
        let more = &self.to.more;
        let mut parts = vec![format!("TYPE {}", self.to.store.key())];
        let mut say = |word: &str, value: Option<&str>| {
            parts.extend(value.map(|value| format!("{word} {}", literal(value))));
        };
        match self.to.way {
            SignIn::Token => say("BEARER_TOKEN", Some(self.secret)),
            SignIn::Anyone => {}
            _ => {
                say("KEY_ID", Some(self.id));
                say("SECRET", Some(self.secret));
                say("SESSION_TOKEN", self.session);
            }
        }
        say("REGION", self.region);
        say("KMS_KEY_ID", more.kms_key.as_deref());
        say("USER_PROJECT", more.project.as_deref());
        match (self.to.store, self.to.endpoint.as_deref()) {
            (Store::R2, account) => say("ACCOUNT_ID", account),
            (_, Some(endpoint)) => {
                let (host, tls) = match endpoint.split_once("://") {
                    Some((scheme, host)) => (host, !scheme.eq_ignore_ascii_case("http")),
                    None => (endpoint, true),
                };
                say("ENDPOINT", Some(host.trim_end_matches('/')));
                // One name for every bucket, unless told otherwise: a
                // store of one's own seldom has a host name for each.
                let style = if more.bucket_in_host { "vhost" } else { "path" };
                say("URL_STYLE", Some(style));
                parts.push(format!("USE_SSL {tls}"));
                if more.unchecked {
                    parts.push("VERIFY_SSL false".to_owned());
                }
            }
            (_, None) => {}
        }
        if more.requester_pays {
            parts.push("REQUESTER_PAYS true".to_owned());
        }
        parts
    }

    fn of_azure(&self) -> Vec<String> {
        let account = self.to.endpoint.as_deref().unwrap_or_default();
        let mut parts = vec!["TYPE azure".to_owned()];
        let mut say = |word: &str, value: &str| parts.push(format!("{word} {}", literal(value)));
        match self.to.way {
            SignIn::ConnectionString => {
                say("CONNECTION_STRING", self.secret);
                return parts;
            }
            SignIn::Principal => {
                say("PROVIDER", "service_principal");
                say(
                    "TENANT_ID",
                    self.to.more.tenant.as_deref().unwrap_or_default(),
                );
                say("CLIENT_ID", self.id);
                say("CLIENT_SECRET", self.secret);
            }
            SignIn::Token | SignIn::AzureLogin => {
                say("PROVIDER", "access_token");
                say("ACCESS_TOKEN", self.secret);
            }
            SignIn::Anyone => {}
            SignIn::Key | SignIn::Profile => {
                say(
                    "CONNECTION_STRING",
                    &format!(
                        "DefaultEndpointsProtocol=https;AccountName={account};\
                         AccountKey={};EndpointSuffix=core.windows.net",
                        self.secret
                    ),
                );
                return parts;
            }
        }
        say("ACCOUNT_NAME", account);
        parts
    }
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

    /// The statement that attaches the lake as `alias`. Unless a person
    /// asked for one, it never makes a lake where there is none, and it
    /// never changes an older one's format: `DuckLake` does the first
    /// unless told not to, and other programs would be locked out by the
    /// second.
    pub(crate) fn attach(&self, alias: &str, how: Opening<'_>) -> String {
        let mut options = vec![
            how.make.map_or_else(
                || "CREATE_IF_NOT_EXISTS false".to_owned(),
                |files| format!("DATA_PATH {}", literal(files)),
            ),
            "AUTOMATIC_MIGRATION false".to_owned(),
        ];
        if how.read_only {
            options.push("READ_ONLY".to_owned());
        }
        let path = match self {
            Self::Postgres { schema, .. } => {
                options.push(format!("META_SECRET {}", literal(CATALOG_SECRET)));
                if let Some(schema) = schema {
                    options.push(format!("METADATA_SCHEMA {}", literal(schema)));
                }
                format!("postgres:{}", self.how().unwrap_or_default())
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

    /// How its server is reached, in libpq's words.
    fn how(&self) -> Option<String> {
        let Self::Postgres {
            ssl_mode, ca_file, ..
        } = self
        else {
            return None;
        };
        let ca = ca_file.map_or_else(String::new, |file| {
            format!(" sslrootcert={}", conninfo(file))
        });
        Some(format!(
            "sslmode={}{ca} connect_timeout=10",
            conninfo(ssl_mode)
        ))
    }

    /// The statement that attaches the catalog's PostgreSQL itself, as
    /// [`LOOKED`], only to be read.
    pub(crate) fn look(&self) -> Option<String> {
        let how = self.how()?;
        Some(format!(
            "ATTACH {} AS {LOOKED} (TYPE postgres, SECRET {}, READ_ONLY)",
            literal(&how),
            literal(CATALOG_SECRET)
        ))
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

    /// Where the catalog itself is, once attached as `alias`.
    pub(crate) fn listed(&self, alias: &str) -> Listed {
        match self {
            Self::Postgres { schema, .. } => Listed::Server {
                attached: format!("__ducklake_metadata_{alias}").into(),
                schema: schema.unwrap_or("public").into(),
            },
            Self::DuckDb { path } | Self::Sqlite { path } => Listed::File((*path).into()),
        }
    }

    /// `DuckDB` leaves an empty file where it looked for one that isn't
    /// there, so a file is looked for first.
    pub(crate) fn must_exist(&self) -> crate::Result<()> {
        match self {
            Self::Postgres { .. } => Ok(()),
            // One in a store is found out by opening it.
            Self::DuckDb { path } if is_far(path) => Ok(()),
            Self::DuckDb { path } | Self::Sqlite { path } => {
                if std::path::Path::new(path).is_file() {
                    Ok(())
                } else {
                    Err(crate::Error::NoCatalog((*path).into()))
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
            Self::DuckDb { path } | Self::Sqlite { path } => name_of(path),
        }
    }
}

/// Whether the file at `path` is in a store or on the web: `DuckDB` only
/// reads one there.
pub(crate) fn is_far(path: &str) -> bool {
    Store::of(path).is_some()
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
    /// The PostgreSQL schema the lake's own tables are in, when it says.
    pub schema: Option<String>,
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
    let option = |name: &str| {
        let at = upper.find(name)?;
        let quote = rest.get(at..)?.find('\'')?;
        Some(quoted_at(rest, at + quote)?.0)
    };
    let data_path = option("DATA_PATH");
    let schema = option("METADATA_SCHEMA").filter(|schema| !schema.is_empty());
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
        schema,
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
    use sequelizer_engine::storage::StoreOptions;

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
            let sql = catalog.attach("shop", Opening::default());
            assert!(sql.contains("CREATE_IF_NOT_EXISTS false"), "{sql}");
            assert!(sql.contains("AUTOMATIC_MIGRATION false"), "{sql}");
            assert!(!sql.contains("READ_ONLY"), "{sql}");
        }
    }

    #[test]
    fn a_password_goes_in_the_secret_and_nowhere_else() {
        let secret = POSTGRES.secret().unwrap();
        assert!(secret.contains("PASSWORD 'it''s'"), "{secret}");
        let attach = POSTGRES.attach(
            "shop",
            Opening {
                read_only: true,
                make: None,
            },
        );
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

    fn keys(store: Store, way: SignIn, endpoint: Option<&str>) -> StoreKeys {
        StoreKeys {
            store,
            way,
            id: "id".into(),
            region: None,
            endpoint: endpoint.map(Box::from),
            more: StoreOptions::default(),
        }
    }

    fn signs_in(to: &StoreKeys) -> String {
        Keys {
            to,
            id: &to.id,
            secret: "it's",
            session: None,
            region: None,
        }
        .sign_in()
    }

    #[test]
    fn a_store_of_ones_own_is_reached_by_its_endpoint() {
        let own = keys(Store::S3, SignIn::Key, Some("http://127.0.0.1:9000/"));
        let sql = signs_in(&own);
        assert!(
            sql.starts_with("CREATE OR REPLACE TEMPORARY SECRET"),
            "{sql}"
        );
        assert!(sql.contains("SECRET 'it''s'"), "{sql}");
        assert!(
            sql.contains("ENDPOINT '127.0.0.1:9000', URL_STYLE 'path', USE_SSL false"),
            "{sql}"
        );
        assert!(!sql.contains("VERIFY_SSL"), "{sql}");
        let by_host = StoreKeys {
            endpoint: Some("minio.example.com".into()),
            more: StoreOptions {
                bucket_in_host: true,
                unchecked: true,
                requester_pays: true,
                kms_key: Some("arn:k".into()),
                ..StoreOptions::default()
            },
            ..own
        };
        let sql = signs_in(&by_host);
        for part in [
            "URL_STYLE 'vhost'",
            "USE_SSL true",
            "VERIFY_SSL false",
            "REQUESTER_PAYS true",
            "KMS_KEY_ID 'arn:k'",
        ] {
            assert!(sql.contains(part), "{part} in {sql}");
        }
        let amazon = signs_in(&keys(Store::S3, SignIn::Key, None));
        assert!(!amazon.contains("ENDPOINT") && !amazon.contains("URL_STYLE"));
        let r2 = signs_in(&keys(Store::R2, SignIn::Key, Some("abc123")));
        assert!(r2.contains("ACCOUNT_ID 'abc123'"), "{r2}");
    }

    #[test]
    fn each_way_in_says_what_it_needs_and_no_more() {
        let public = signs_in(&keys(Store::S3, SignIn::Anyone, None));
        assert!(!public.contains("KEY_ID"), "{public}");
        let google = signs_in(&keys(Store::Gcs, SignIn::Token, None));
        assert!(google.contains("BEARER_TOKEN") && !google.contains("KEY_ID"));
        let azure = |way| signs_in(&keys(Store::Azure, way, Some("shop")));
        assert!(azure(SignIn::Key).contains("AccountName=shop;AccountKey=it''s;"));
        assert!(!azure(SignIn::ConnectionString).contains("ACCOUNT_NAME"));
        assert!(azure(SignIn::Principal).contains("CLIENT_ID 'id', CLIENT_SECRET"));
        assert!(azure(SignIn::AzureLogin).contains("ACCESS_TOKEN 'it''s', ACCOUNT_NAME 'shop'"));
        assert!(!azure(SignIn::Anyone).contains("it''s"));
    }

    #[test]
    fn a_token_for_the_web_goes_to_its_own_address_alone() {
        let to = keys(Store::Web, SignIn::Token, Some("https://files.example.com"));
        let sql = signs_in(&to);
        // Ended, or files.example.com.evil.net would be sent it too.
        assert!(sql.contains("SCOPE 'https://files.example.com/'"), "{sql}");
    }

    #[test]
    fn a_file_in_a_store_is_told_from_one_here() {
        assert!(is_far("s3://b/shop.duckdb") && is_far("https://a.example/x.duckdb"));
        assert!(!is_far("/data/shop.duckdb") && !is_far("shop.duckdb"));
    }

    #[test]
    fn an_attach_statement_is_read_whole() {
        let read = read_address(
            "ATTACH 'ducklake:postgres:dbname=shop host=db.example.com user=app password=''p w''' \
             AS lake (METADATA_SCHEMA 'lake_catalog', DATA_PATH 's3://bucket/shop/');",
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
        assert_eq!(read.schema.as_deref(), Some("lake_catalog"));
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
