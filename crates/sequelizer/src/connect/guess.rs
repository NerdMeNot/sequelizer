//! What follows from the names typed, until the person says otherwise:
//! the environment a connection is put in, whether its server is on this
//! Mac, the name it is saved under; and the words for a connection that
//! failed. No IO.

use sequelizer_engine::told_by;
use sequelizer_engine::way::Way;
use sequelizer_engine::{ConnectProblem, Engine, Hue, Protection, address};
use sequelizer_store::Environment;

use crate::db::Target;

/// The environment a connection to `database` on `host` is put in: guessed
/// from its names, the person's first of that kind (the one its names
/// name, if any); else, for one that is `here`, on this Mac, the first
/// personal one, and for any other the first shared one.
pub fn environment<'a>(
    environments: &'a [Environment],
    host: &str,
    database: &str,
    here: bool,
) -> Option<&'a Environment> {
    let first = |kind: Protection| environments.iter().find(|e| e.protection == kind);
    let named = |kind: Protection| {
        environments
            .iter()
            .filter(|e| e.protection == kind)
            .find(|e| names(host, database, &e.name))
    };
    Protection::guess(host, database)
        .and_then(|kind| named(kind).or_else(|| first(kind)))
        .or_else(|| first(Protection::Personal).filter(|_| here))
        .or_else(|| first(Protection::Shared))
        .or_else(|| environments.iter().find(|e| !e.is_protected()))
}

/// The word in the host or the database's name that names `environment`,
/// as teams shorten them: `db-stg` is staging, `prd` production.
pub fn naming_word<'a>(host: &'a str, database: &'a str, environment: &str) -> Option<&'a str> {
    const SHORT: [(&str, &str); 6] = [
        ("stg", "staging"),
        ("stage", "staging"),
        ("prod", "production"),
        ("prd", "production"),
        ("dev", "development"),
        ("test", "testing"),
    ];
    told_by(host)
        .split(|c: char| !c.is_ascii_alphanumeric())
        .chain(database.split(|c: char| !c.is_ascii_alphanumeric()))
        .find(|word| {
            word.eq_ignore_ascii_case(environment)
                || SHORT.iter().any(|(short, long)| {
                    word.eq_ignore_ascii_case(short) && environment.eq_ignore_ascii_case(long)
                })
        })
}

fn names(host: &str, database: &str, environment: &str) -> bool {
    naming_word(host, database, environment).is_some()
}

/// Where a new connection starts before anything is typed: the first
/// shared environment, else the first that isn't protected, else the
/// first; an empty list (an unreadable store) gives a protected
/// placeholder, the strictest.
pub fn first_shared(environments: &[Environment]) -> Environment {
    let found = environments
        .iter()
        .find(|e| e.protection == Protection::Shared)
        .or_else(|| environments.iter().find(|e| !e.is_protected()))
        .or_else(|| environments.first());
    // The form keeps its own; the list stays the page's.
    found.cloned().unwrap_or_else(|| Environment {
        id: 0,
        name: "production".into(),
        protection: Protection::Protected,
        hue: Hue::Red,
    })
}

/// Whether `host` is this Mac: loopback, or a socket's directory.
pub fn on_this_mac(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]") || address::is_socket(host)
}

/// What a new connection is called until the person says: after its
/// database, and its host too where another in `taken` has that name.
pub fn new_name(database: &str, host: &str, taken: &[Box<str>]) -> String {
    if taken.iter().any(|t| t.eq_ignore_ascii_case(database)) {
        free_name(default_name(database, host), taken)
    } else {
        database.to_owned()
    }
}

/// What a saved connection's history and catalog are kept under, never
/// shown: its database, and the host when that isn't this Mac.
pub fn default_name(database: &str, host: &str) -> String {
    if database.is_empty() || host.is_empty() || on_this_mac(host) {
        database.to_owned()
    } else {
        format!("{database} on {host}")
    }
}

/// `name`, or the first of "`name` 2", "`name` 3"… that no saved
/// connection in `taken` has: saved names are unique.
pub fn free_name(name: String, taken: &[Box<str>]) -> String {
    let is_taken = |candidate: &str| taken.iter().any(|t| &**t == candidate);
    if !is_taken(&name) {
        return name;
    }
    (2_u32..10_000)
        .map(|n| format!("{name} {n}"))
        .find(|candidate| !is_taken(candidate))
        .unwrap_or(name)
}

/// A port as typed, or why it isn't one; empty is `default`.
pub fn port(text: &str, default: u16) -> Result<u16, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(default);
    }
    text.parse()
        .map_err(|_| format!("The port is a number from 1 to 65535, not {text:?}."))
}

/// Why connecting to `target` failed, in a sentence or two anyone can
/// act on. `message` is the driver's own, for what it alone can say.
pub fn plainly(problem: ConnectProblem, target: &Target, message: &str) -> String {
    // Through a bastion or a proxy, that is what this Mac reaches for.
    let (host, port) = match &target.way {
        Some(Way::Bastion(route)) => (&route.host, route.port),
        Some(Way::Proxy(proxy)) => (&proxy.host, proxy.port),
        Some(Way::Helper(_)) | None => (&target.host, target.port),
    };
    if target.lake.is_some() && problem == ConnectProblem::NoLake {
        return format!(
            "There’s no lake at {}. Check where its catalog is, or make a new lake there from New connection.",
            target.place()
        );
    }
    if let Some(file) = &target.file {
        let name = file.engine.display_name();
        let path = &file.path;
        match problem {
            ConnectProblem::NoFile => {
                return format!(
                    "There’s no file at {path}. It may have been moved or renamed: Edit says where it is now."
                );
            }
            ConnectProblem::NotThatFile => {
                return format!("{path} isn’t a {name} database.");
            }
            ConnectProblem::HeldElsewhere => {
                return format!("Another app has {path} open. Close it there, then try again.");
            }
            _ => {}
        }
    }
    // A database at an address of its own has no server's name apart.
    let at = target.file.as_ref().map_or_else(
        || address::place(target.engine(), host, port),
        |file| file.path.to_string(),
    );
    if target.engine().takes_token() {
        match problem {
            ConnectProblem::UnknownHost => {
                return format!(
                    "There’s no server at {at} that this Mac can find. Check its name."
                );
            }
            ConnectProblem::PasswordNeeded => {
                return "The database wants an auth token.".to_owned();
            }
            ConnectProblem::PasswordRefused => {
                return "The database turned this token down. It may have run out, or be another database’s."
                    .to_owned();
            }
            ConnectProblem::NoSuchDatabase => {
                return format!(
                    "There’s no database at {at}. It may have been removed or renamed."
                );
            }
            _ => {}
        }
    }
    if let Some(words) = plainly_another(problem, target, &at) {
        return words;
    }
    match problem {
        ConnectProblem::UnknownHost => format!(
            "There’s no server called {host} that this Mac can find. Check its name, or whether you need a VPN."
        ),
        ConnectProblem::Unreachable => match &target.way {
            Some(Way::Bastion(_)) => {
                format!("Nothing is answering at {host}:{port}. Is the bastion running?")
            }
            Some(Way::Proxy(_)) => {
                format!("Nothing is answering at {host}:{port}. Is the proxy running?")
            }
            Some(Way::Helper(helper)) => format!(
                "{} opened the way, but {at} doesn’t answer at its end. Check the host and port, and that the database is running.",
                helper.program()
            ),
            None => format!("Nothing is answering at {at}. Is the database running?"),
        },
        ConnectProblem::TimedOut => format!(
            "{at} didn’t answer in time. A firewall may be in the way, or you may need a VPN."
        ),
        ConnectProblem::PasswordNeeded => {
            format!("The database wants a password for {}.", target.user)
        }
        ConnectProblem::PasswordRefused => format!(
            "The database turned this password down for {}.",
            target.user
        ),
        ConnectProblem::NoSuchDatabase => format!(
            "The server answers, but it has no database called {}.",
            target.database
        ),
        ConnectProblem::HelperMissing => {
            format!("{message}. Install it, or reach the database another way.")
        }
        ConnectProblem::Other
        | ConnectProblem::NoLogin
        | ConnectProblem::HelperFailed
        | ConnectProblem::ProxyFailed => message.to_owned(),
        _ => format!("{}.", explain(problem, target.engine()).0),
    }
}

/// Why, where what answers at `at` isn't the server meant.
fn plainly_another(problem: ConnectProblem, target: &Target, at: &str) -> Option<String> {
    match problem {
        ConnectProblem::OtherServer(Some(found)) => Some(format!(
            "{at} is a {} server, and this connection is to {}. Check the port, or make a new connection for it.",
            found.display_name(),
            target.engine().display_name()
        )),
        ConnectProblem::OtherServer(None) => Some(format!(
            "Something at {at} takes the connection and says nothing. The port may be another program’s."
        )),
        ConnectProblem::HungUp => Some(format!(
            "Something at {at} closed the connection before the database said a word. It may be stopped or still starting behind it."
        )),
        _ => None,
    }
}

/// The same where a token signs in, for what is said otherwise there.
const fn explain_token(problem: ConnectProblem) -> Option<(&'static str, &'static str)> {
    match problem {
        ConnectProblem::Tls => Some((
            "The secure connection failed",
            "The server’s certificate couldn’t be verified. Sequelizer never falls back to an unencrypted connection by itself.",
        )),
        ConnectProblem::PasswordNeeded => Some((
            "This database wants an auth token",
            "Make one on the database’s page at turso.tech, or with turso db tokens create.",
        )),
        ConnectProblem::PasswordRefused => Some((
            "The auth token was turned down",
            "It may have run out, or be another database’s. Make a new one on the database’s page at turso.tech, or with turso db tokens create.",
        )),
        ConnectProblem::NoSuchDatabase => Some((
            "That database doesn’t exist",
            "The server answers, but not for this address. Check the database’s URL.",
        )),
        _ => None,
    }
}

/// The same for what stops on the way there, which no engine has a say in.
const fn explain_way(problem: ConnectProblem) -> Option<(&'static str, &'static str)> {
    match problem {
        ConnectProblem::SshHostUnknown => Some((
            "This bastion’s key isn’t known yet",
            "Sequelizer hasn’t met this SSH server before. Check the fingerprint with whoever runs the bastion, then trust it.",
        )),
        ConnectProblem::SshHostChanged => Some((
            "The bastion’s key has changed",
            "It doesn’t match the key you trusted for this bastion. It may have been rebuilt, or something may be in the middle. Trust the new key only once whoever runs the bastion confirms its fingerprint.",
        )),
        ConnectProblem::SshRefused => Some((
            "The bastion refused the key",
            "No key offered was accepted for this SSH user. Check the user, and that the key is in ssh-agent (ssh-add -l) or that the key file is the right one.",
        )),
        ConnectProblem::SshNoKeys => Some((
            "No key to sign in to the bastion with",
            "ssh-agent has no keys, or the key file couldn’t be read. Choose the key file again, or add a key to ssh-agent with ssh-add.",
        )),
        ConnectProblem::SshPassphraseNeeded => Some((
            "The key file needs its passphrase",
            "It is locked with one. Type it under the bastion.",
        )),
        ConnectProblem::SshPassphraseRefused => Some((
            "The passphrase doesn’t unlock the key file",
            "Check it and type it again. The key file itself was read.",
        )),
        ConnectProblem::SshPasswordNeeded => Some((
            "The bastion wants a password",
            "Type the SSH user’s password under the bastion.",
        )),
        ConnectProblem::SshPasswordRefused => Some((
            "The bastion turned the password down",
            "Check the SSH user and type their password again.",
        )),
        ConnectProblem::SshKeysOnly => Some((
            "The bastion takes no password",
            "It lets this SSH user in with a key only: pick ssh-agent or a key file under the bastion.",
        )),
        ConnectProblem::SshCodeNeeded => Some((
            "The bastion asks for a code too",
            "Sequelizer can’t answer that. Use a key the bastion lets in without one.",
        )),
        ConnectProblem::SshJump => Some((
            "The first bastion couldn’t reach the second",
            "SSH signed in to the first, but it couldn’t open a connection to the other. Check the bastion’s host as the first one sees it, and that the first allows forwarding.",
        )),
        ConnectProblem::ProxyRefused => Some((
            "The proxy didn’t let this user in",
            "It asks for a user and a password, or turned down the ones it got. Check both under Proxy.",
        )),
        ConnectProblem::ProxyFailed => Some((
            "The proxy couldn’t reach the database",
            "The proxy answers. Check the database’s host and port as the proxy sees them, that it is the kind of proxy picked, and that its rules allow the port.",
        )),
        ConnectProblem::HelperMissing => Some((
            "a program it needs isn’t installed",
            "Install it, then try again; or reach the database another way.",
        )),
        ConnectProblem::HelperFailed => Some((
            "The way there failed",
            "The program that opens it said why. Run in a terminal, it would say the same: sign in there if it asks for that.",
        )),
        ConnectProblem::SshTunnel => Some((
            "The bastion couldn’t reach the database",
            "SSH signed in, but the bastion couldn’t open a connection to the database’s host and port. Check the host as the bastion sees it, and that the bastion allows forwarding.",
        )),
        _ => None,
    }
}

/// The same for a file, a lake and the store its files are in.
const fn explain_files(problem: ConnectProblem) -> Option<(&'static str, &'static str)> {
    match problem {
        ConnectProblem::NoLake => Some((
            "There’s no lake there yet",
            "Nothing in that place is a DuckLake. Check the catalog’s database and schema, or make a new lake there.",
        )),
        ConnectProblem::HeldElsewhere => Some((
            "Another program has it open",
            "A DuckDB file is open in one program at a time. Close it there, then try again. A lake can be listed in PostgreSQL instead, and shared.",
        )),
        ConnectProblem::NoFile => Some((
            "There’s no file there",
            "Check where it is, or make a new database there.",
        )),
        ConnectProblem::NotThatFile => Some((
            "That file is something else",
            "It isn’t a database of the engine picked, or it is damaged.",
        )),
        ConnectProblem::FilesRefused => Some((
            "The files wouldn’t open with that key",
            "The store turned it down. Check the key, its secret and the region, and that it may read what is there.",
        )),
        ConnectProblem::FilesUnreachable => Some((
            "The files in the store couldn’t be reached",
            "Check the store’s address and region, or that what is there hasn’t moved.",
        )),
        _ => None,
    }
}

/// What to say about a failed connect: a headline and what to try. The
/// words hold for every engine.
pub fn explain(problem: ConnectProblem, engine: Engine) -> (String, &'static str) {
    if engine.takes_token()
        && let Some((headline, advice)) = explain_token(problem)
    {
        return (headline.into(), advice);
    }
    if let Some((headline, advice)) = explain_way(problem).or_else(|| explain_files(problem)) {
        return (headline.into(), advice);
    }
    match problem {
        ConnectProblem::UnknownHost => (
            "The host name wasn’t found".into(),
            "Check how the host is spelled, or whether this Mac needs a VPN to see it.",
        ),
        ConnectProblem::Unreachable => (
            "Nothing answered there".into(),
            "The server may be stopped, or its address may be wrong, or a firewall refused the connection.",
        ),
        ConnectProblem::TimedOut => (
            "No answer from the server".into(),
            "Usually a firewall or security group between this Mac and the server; the server itself never saw the attempt.",
        ),
        ConnectProblem::OtherServer(Some(found)) => (
            format!("This is a {} server", found.display_name()),
            "It answers at this address, and it isn’t the kind picked.",
        ),
        ConnectProblem::OtherServer(None) => (
            "It said nothing".into(),
            "Something takes connections there, and doesn’t answer as a database does. The port may be another program’s, or the server too busy.",
        ),
        ConnectProblem::HungUp => (
            "It closed the connection".into(),
            "Something answered there, and not a word came from a database. It may be stopped or still starting behind that address, or the port is another service’s.",
        ),
        ConnectProblem::Tls => (
            "The secure connection failed".into(),
            "The server’s certificate couldn’t be verified. If it comes from an authority of your company’s own, add that under Certificates…",
        ),
        ConnectProblem::NoTls => (
            "This server doesn’t offer encryption".into(),
            "Many don’t, on your own Mac or inside a private network. Sequelizer never turns encryption off by itself.",
        ),
        ConnectProblem::TlsWanted => (
            "The server turned an unencrypted connection away".into(),
            "Encryption is off here, and it may only let encrypted ones in. If it still says no, its access rules have no entry for this address, user and database.",
        ),
        ConnectProblem::VerifyFirst => (
            "The server has to be verified first".into(),
            "This login’s password is sent as it is, so only to a server that proves who it is.",
        ),
        ConnectProblem::PasswordNeeded => (
            "This server needs a password".into(),
            "Type it in the Password field.",
        ),
        ConnectProblem::PasswordRefused => (
            "The password was turned down".into(),
            "The server checked it and said no. If it was changed recently, type the new one.",
        ),
        ConnectProblem::NoLogin => (
            "No login was given".into(),
            "The database wasn’t asked yet: the login comes from the cloud first.",
        ),
        ConnectProblem::LoginRefused => (
            "The database didn’t let this login in".into(),
            "The cloud vouched for it, and the database said no. Its user has to be made for signing in this way there, spelled the same, and the host has to be the database’s own address, not another name for it.",
        ),
        ConnectProblem::NotAllowed => (
            "The server doesn’t let this login in".into(),
            "Its access rules have no entry for this address, user and database, or the login can’t sign in. Someone who administers the server can check.",
        ),
        ConnectProblem::NoSuchDatabase => (
            "That database doesn’t exist".into(),
            "The login worked. Check the database’s name.",
        ),
        ConnectProblem::TooOld(unsupported) => (
            format!(
                "{} {} isn’t supported",
                unsupported.engine, unsupported.found
            ),
            "Sequelizer works with the versions still getting security fixes.",
        ),
        _ => ("Couldn’t connect".into(), "The server’s message says why."),
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::{Unsupported, Version};
    use sequelizer_store::Environment;

    use super::*;

    fn env(id: i64, name: &str, protection: Protection, hue: Hue) -> Environment {
        Environment {
            id,
            name: name.into(),
            protection,
            hue,
        }
    }

    #[test]
    fn a_host_names_the_environment_as_teams_shorten_it() {
        assert_eq!(
            naming_word("db-stg.internal", "orders", "staging"),
            Some("stg")
        );
        assert_eq!(naming_word("db.internal", "orders_uat", "UAT"), Some("uat"));
        assert!(names("prd-1.internal", "orders", "production"));
        assert!(!names("db-stg.internal", "orders", "development"));
        // Inside another word it isn't one: "product" is not "prod".
        assert!(!names("products.internal", "orders", "production"));
    }

    #[test]
    fn a_connection_goes_to_the_environment_its_names_name() {
        let all = [
            env(1, "development", Protection::Personal, Hue::Green),
            env(2, "staging", Protection::Shared, Hue::Amber),
            env(3, "production", Protection::Protected, Hue::Red),
        ];
        let id = |host| environment(&all, host, "orders", false).map(|e| e.id);
        assert_eq!(id("db.staging.internal"), Some(2));
        assert_eq!(id("db.prod.internal"), Some(3));
        // Nothing in the names: the first shared one.
        assert_eq!(id("10.0.0.4"), Some(2));
        assert_eq!(environment(&[], "db", "orders", true), None);
        // A file here is this Mac's, unless its name says otherwise.
        let file = |name| environment(&all, "", name, true).map(|e| e.id);
        assert_eq!((file("shop"), file("shop-prod")), (Some(1), Some(3)));
    }

    #[test]
    fn every_problem_has_words_and_an_old_server_names_its_version() {
        let old = Unsupported {
            engine: Engine::Postgres,
            found: Version::new(13, 9),
            oldest: Version::new(14, 0),
        };
        let (headline, _) = explain(ConnectProblem::TooOld(old), Engine::Postgres);
        assert_eq!(headline, "PostgreSQL 13.9 isn’t supported");
        for problem in [
            ConnectProblem::UnknownHost,
            ConnectProblem::Unreachable,
            ConnectProblem::TimedOut,
            ConnectProblem::HungUp,
            ConnectProblem::ProxyRefused,
            ConnectProblem::ProxyFailed,
            ConnectProblem::HelperMissing,
            ConnectProblem::HelperFailed,
            ConnectProblem::Tls,
            ConnectProblem::PasswordNeeded,
            ConnectProblem::PasswordRefused,
            ConnectProblem::NotAllowed,
            ConnectProblem::LoginRefused,
            ConnectProblem::NoLogin,
            ConnectProblem::NoSuchDatabase,
            ConnectProblem::SshHostUnknown,
            ConnectProblem::SshHostChanged,
            ConnectProblem::SshRefused,
            ConnectProblem::SshNoKeys,
            ConnectProblem::SshPassphraseNeeded,
            ConnectProblem::SshPassphraseRefused,
            ConnectProblem::SshPasswordNeeded,
            ConnectProblem::SshPasswordRefused,
            ConnectProblem::SshKeysOnly,
            ConnectProblem::SshCodeNeeded,
            ConnectProblem::SshTunnel,
            ConnectProblem::SshJump,
        ] {
            let (unsaid, _) = explain(ConnectProblem::Other, Engine::Postgres);
            let (headline, _) = explain(problem, Engine::Postgres);
            assert_ne!(headline, unsaid, "{problem:?}");
        }
        for problem in [ConnectProblem::Unreachable, ConnectProblem::Other] {
            let (headline, advice) = explain(problem, Engine::Postgres);
            assert!(!headline.is_empty() && !advice.is_empty(), "{problem:?}");
        }
    }

    #[test]
    fn a_server_on_this_mac_is_named_after_its_database() {
        for host in ["localhost", "127.0.0.1", "::1", "/tmp"] {
            assert!(on_this_mac(host), "{host}");
            assert_eq!(default_name("sqz_demo", host), "sqz_demo");
        }
        assert!(!on_this_mac("db.example.internal"));
        assert!(!on_this_mac("127.0.0.2.example.com"));
        assert_eq!(
            default_name("orders", "db.example.internal"),
            "orders on db.example.internal"
        );
        assert_eq!(default_name("", "db.example.internal"), "");
    }

    #[test]
    fn a_port_is_a_number_or_the_default_when_empty() {
        assert_eq!(port("", 5432), Ok(5432));
        assert_eq!(port(" 6543 ", 5432), Ok(6543));
        assert!(port("70000", 5432).is_err());
        assert!(port("db", 22).is_err());
    }

    #[test]
    fn a_token_is_never_called_a_password() {
        for problem in [
            ConnectProblem::Tls,
            ConnectProblem::PasswordNeeded,
            ConnectProblem::PasswordRefused,
            ConnectProblem::NoSuchDatabase,
        ] {
            let (headline, advice) = explain(problem, Engine::Turso);
            for word in ["assword", "login", "Encryption"] {
                assert!(
                    !headline.contains(word) && !advice.contains(word),
                    "{problem:?}"
                );
            }
        }
    }

    #[test]
    fn a_default_name_never_repeats_a_saved_one() {
        let taken: Vec<Box<str>> = vec!["postgres".into(), "postgres 2".into()];
        assert_eq!(new_name("orders", "db.example.com", &taken), "orders");
        assert_eq!(
            new_name("postgres", "db.example.com", &taken),
            "postgres on db.example.com"
        );
        assert_eq!(new_name("postgres", "localhost", &taken), "postgres 3");
        assert_eq!(free_name("orders".to_owned(), &taken), "orders");
        assert_eq!(free_name("postgres".to_owned(), &taken), "postgres 3");
        assert_eq!(free_name("postgres".to_owned(), &[]), "postgres");
    }
}
