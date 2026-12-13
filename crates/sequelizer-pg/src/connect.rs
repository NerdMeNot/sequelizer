//! Connecting, one step at a time: find the address, reach the server
//! (directly or through the bastion), agree on TLS, sign in, read the
//! version. [`crate::Server::connect`] takes the steps silently; [`test`]
//! reports each as it is taken, then checks what the login can see.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use sequelizer_engine::{Checked, Engine, Level, Reach, Step, Version};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use tokio_postgres::{Client, NoTls};

use crate::dial::{self, DialError, Dialer, Wire};
use crate::{ConnectOptions, Error, NO_PARAMS, Result, Tls, pg_config, server_version, ssh, tls};

/// Where reports of each step go. The silent connect drops them.
pub type Report<'r> = &'r mut (dyn FnMut(Checked) + Send);

/// An open connection, before it becomes a [`crate::Server`].
pub struct Opened {
    pub client: Client,
    pub driver: JoinHandle<std::result::Result<(), tokio_postgres::Error>>,
    /// Becomes true once the socket ended, however it ended.
    pub ended: watch::Receiver<bool>,
    pub dialer: Dialer,
    pub version: Version,
}

/// What a connection test found beyond connecting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tested {
    pub version: Version,
    /// "What this login can see", most basic first.
    pub reach: Vec<Reach>,
    pub took: Duration,
}

/// Takes every step of connecting, reporting each to `report`.
pub async fn open(options: &ConnectOptions<'_>, report: Report<'_>) -> Result<Opened> {
    let timeout = options.connect_timeout;
    let (first_host, first_port) = options.route.map_or((options.host, options.port), |route| {
        (&*route.host, route.port)
    });

    let started = Instant::now();
    let addresses = dial::resolve(first_host, first_port, timeout)
        .await
        .map_err(|error| Error::Network(Box::new(error)));
    let addresses = finish_tried(
        report,
        Step::Dns,
        started,
        addresses,
        || first_host.to_owned(),
        |found| lookup_detail(first_host, found),
    )?;

    let (stream, dialer): (Box<dyn Wire>, Dialer) = if let Some(route) = options.route {
        let started = Instant::now();
        let session = async {
            let (stream, _) = dial::first_answering(&addresses, timeout)
                .await
                .map_err(|error| Error::Network(Box::new(error)))?;
            tokio::time::timeout(
                timeout,
                ssh::open(
                    route,
                    options.ssh_key,
                    options.ssh_passphrase,
                    options.trusted_hosts,
                    stream,
                ),
            )
            .await
            .map_err(|_| Error::Network(Box::new(timed_out())))?
            .map_err(|failure| Error::Ssh(Box::new(failure)))
        }
        .await;
        // The step's words are a copy of how it signed in: shown, not kept.
        let (tunnel, _) = finish_tried(
            report,
            Step::Ssh,
            started,
            session,
            || format!("{}:{} as {}", route.host, route.port, route.user),
            |(_, how)| how.clone(),
        )?;
        let dialer = Dialer::Tunnel {
            tunnel,
            host: Arc::from(options.host),
            port: options.port,
        };
        let started = Instant::now();
        let stream = dialer.dial(timeout).await.map_err(Error::from);
        let from_bastion = || format!("{}:{} from the bastion", options.host, options.port);
        let stream = finish_tried(report, Step::Tcp, started, stream, from_bastion, |_| {
            from_bastion()
        })?;
        (stream, dialer)
    } else {
        let started = Instant::now();
        let reached = dial::first_answering(&addresses, timeout)
            .await
            .map_err(|error| Error::Network(Box::new(error)));
        let (stream, address) = finish_tried(
            report,
            Step::Tcp,
            started,
            reached,
            || format!("{}:{}", options.host, options.port),
            |(_, at)| format!("{}:{}", options.host, at.port()),
        )?;
        (Box::new(stream), Dialer::Direct(address))
    };

    let (client, driver, ended) = sign_in(options, stream, report).await?;

    let started = Instant::now();
    let version = async {
        let version = server_version(&client).await?;
        Engine::Postgres.check(version)?;
        Ok(version)
    }
    .await;
    let version = finish(report, Step::Version, started, version, |v| {
        format!(
            "server_version_num → {} (PostgreSQL {v})",
            u32::from(v.major) * 10_000 + u32::from(v.minor)
        )
    })?;

    Ok(Opened {
        client,
        driver,
        ended,
        dialer,
        version,
    })
}

/// Drives the connection's socket, then says it ended, however it ended:
/// the server went away, the network dropped, or the client was dropped.
async fn drive(
    connection: impl Future<Output = std::result::Result<(), tokio_postgres::Error>>,
    ended: watch::Sender<bool>,
) -> std::result::Result<(), tokio_postgres::Error> {
    let result = connection.await;
    ended.send_replace(true);
    result
}

/// TLS, then signing in, as two steps: tokio-postgres negotiates TLS and
/// signs in in one call, and the TLS connector reports when its part ends.
async fn sign_in(
    options: &ConnectOptions<'_>,
    stream: Box<dyn Wire>,
    report: Report<'_>,
) -> Result<(
    Client,
    JoinHandle<std::result::Result<(), tokio_postgres::Error>>,
    watch::Receiver<bool>,
)> {
    let config = pg_config(options);
    let started = Instant::now();
    let (handshake_to, handshake) = oneshot::channel();
    let (ended_to, ended) = watch::channel(false);
    let connecting = async {
        match options.tls {
            Tls::Off => {
                let (client, connection) = config.connect_raw(stream, NoTls).await?;
                Ok((client, tokio::spawn(drive(connection, ended_to))))
            }
            Tls::Require | Tls::VerifyFull => {
                let connect =
                    tls::Connector::new(options.tls == Tls::VerifyFull, options.tls_files)?
                        .connect_to(options.host, Some(handshake_to))
                        .map_err(|error| Error::Unexpected(error.to_string().into()))?;
                let (client, connection) = config.connect_raw(stream, connect).await?;
                Ok((client, tokio::spawn(drive(connection, ended_to))))
            }
        }
    };
    let connected: Result<_> = tokio::time::timeout(options.connect_timeout, connecting)
        .await
        .unwrap_or_else(|_| Err(Error::Network(Box::new(timed_out()))));
    let handshake = handshake.await.ok();

    // The TLS step: off, done, or where it stopped.
    let tls_took = handshake.map_or(Duration::ZERO, |h| h.took);
    match (options.tls, handshake) {
        (Tls::Off, _) => report(Checked {
            step: Step::Tls,
            level: Level::Note,
            detail: "off: plain TCP, as this connection is set".into(),
            error: None,
            took: Duration::ZERO,
        }),
        (_, Some(done)) => report(Checked {
            step: Step::Tls,
            level: Level::Ok,
            detail: format!(
                "{}, certificate {}",
                done.version.unwrap_or("TLS"),
                if options.tls == Tls::VerifyFull {
                    "checked against the Keychain"
                } else {
                    "not checked (require)"
                }
            )
            .into(),
            error: None,
            took: done.took,
        }),
        (_, None) => {
            // No handshake finished: TLS is what failed.
            let error = connected.as_ref().err().map(ToString::to_string);
            report(Checked {
                step: Step::Tls,
                level: Level::Failed,
                detail: "no secure connection".into(),
                error: error.map(Into::into),
                took: started.elapsed(),
            });
            return connected.map(|(client, driver)| (client, driver, ended));
        }
    }

    let took = started.elapsed().saturating_sub(tls_took);
    let as_whom = format!(
        "as {}{}",
        options.user,
        if options.password.is_some() {
            // Where the password came from (typed, the Keychain) is the
            // app's to know, not the driver's.
            ", with a password"
        } else {
            ", without a password"
        }
    );
    match connected {
        Ok(opened) => {
            report(Checked {
                step: Step::SignIn,
                level: Level::Ok,
                detail: as_whom.into(),
                error: None,
                took,
            });
            let (client, driver) = opened;
            Ok((client, driver, ended))
        }
        Err(error) => {
            report(Checked {
                step: Step::SignIn,
                level: Level::Failed,
                detail: as_whom.into(),
                error: Some(with_code(&error).into()),
                took,
            });
            Err(error)
        }
    }
}

/// Connects as [`open`] does, then checks what the login can see, the
/// extensions some screens use, and the server's clock; then disconnects.
pub async fn test(options: &ConnectOptions<'_>, report: Report<'_>) -> Result<Tested> {
    let started = Instant::now();
    let opened = open(options, report).await?;
    let client = &opened.client;

    let begun = Instant::now();
    let privileges = client
        .query_typed_one(
            "SELECT pg_has_role(current_user, 'pg_monitor', 'MEMBER') \
                 OR (SELECT rolsuper FROM pg_roles WHERE rolname = current_user), \
             coalesce((SELECT has_schema_privilege(n.oid, 'CREATE') \
                       FROM pg_namespace n WHERE n.nspname = 'public'), false)",
            NO_PARAMS,
        )
        .await
        .and_then(|row| Ok((row.try_get::<_, bool>(0)?, row.try_get::<_, bool>(1)?)))
        .map_err(Error::from);
    let (monitor, create) = finish(report, Step::Privileges, begun, privileges, |(m, c)| {
        format!(
            "pg_monitor → {} · CREATE on schema public → {}",
            yes(*m),
            yes(*c)
        )
    })?;

    let begun = Instant::now();
    let extensions = client
        .query_typed(
            "SELECT extname::text, extversion FROM pg_extension \
             WHERE extname IN ('pg_stat_statements', 'pgstattuple', 'hypopg') ORDER BY extname",
            NO_PARAMS,
        )
        .await
        .and_then(|rows| {
            rows.iter()
                .map(|row| Ok((row.try_get::<_, String>(0)?, row.try_get::<_, String>(1)?)))
                .collect::<std::result::Result<Vec<_>, _>>()
        })
        .map_err(Error::from);
    let installed = finish(report, Step::Extensions, begun, extensions, |found| {
        extensions_detail(found)
    })?;
    // The step is a note when an extension some screens use is missing.
    let version_of = |name: &str| {
        installed
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    };

    let begun = Instant::now();
    let before = SystemTime::now();
    let clock = client
        .query_typed_one(
            "SELECT extract(epoch FROM clock_timestamp())::float8",
            NO_PARAMS,
        )
        .await
        .and_then(|row| row.try_get::<_, f64>(0))
        .map_err(Error::from);
    let after = SystemTime::now();
    let skew = clock.map(|server| server - midpoint(before, after));
    finish(report, Step::Clock, begun, skew, |s| clock_detail(*s))?;

    let version = opened.version;
    let reach = reach(version, monitor, create, version_of);
    // Disconnects: the test keeps nothing open.
    drop(opened);
    Ok(Tested {
        version,
        reach,
        took: started.elapsed(),
    })
}

/// Reports a step's outcome and passes the value on.
fn finish<T>(
    report: Report<'_>,
    step: Step,
    started: Instant,
    outcome: Result<T>,
    detail: impl FnOnce(&T) -> String,
) -> Result<T> {
    finish_tried(report, step, started, outcome, String::new, detail)
}

/// As [`finish`], saying what was tried when the step fails: the host
/// looked up, the bastion signed in to, the port dialled.
fn finish_tried<T>(
    report: Report<'_>,
    step: Step,
    started: Instant,
    outcome: Result<T>,
    tried: impl FnOnce() -> String,
    detail: impl FnOnce(&T) -> String,
) -> Result<T> {
    let took = started.elapsed();
    match outcome {
        Ok(value) => {
            let text = detail(&value);
            report(Checked {
                step,
                level: note_level(step, &text),
                detail: text.into(),
                error: None,
                took,
            });
            Ok(value)
        }
        Err(error) => {
            report(Checked {
                step,
                level: Level::Failed,
                detail: tried().into(),
                error: Some(with_code(&error).into()),
                took,
            });
            Err(error)
        }
    }
}

fn note_level(step: Step, detail: &str) -> Level {
    let note = match step {
        Step::Extensions => detail.contains("not installed"),
        Step::Clock => !detail.starts_with("matches"),
        _ => false,
    };
    if note { Level::Note } else { Level::Ok }
}

/// The server's message with its SQLSTATE, as the boards show it.
fn with_code(error: &Error) -> String {
    match error.sql_state() {
        Some(code) => format!("{error} ({code})"),
        None => error.to_string(),
    }
}

fn lookup_detail(host: &str, found: &[SocketAddr]) -> String {
    let first = found.first().map(SocketAddr::ip);
    match first {
        Some(ip) if ip.to_string() == host => format!("{host} (an address: nothing to look up)"),
        Some(ip) => format!("{host} → {ip}"),
        None => host.to_owned(),
    }
}

fn extensions_detail(found: &[(String, String)]) -> String {
    let wanted = ["pg_stat_statements", "pgstattuple", "hypopg"];
    let mut parts: Vec<String> = found.iter().map(|(n, v)| format!("{n} {v}")).collect();
    parts.extend(
        wanted
            .iter()
            .filter(|w| !found.iter().any(|(n, _)| n == *w))
            .map(|w| format!("{w} not installed")),
    );
    parts.join(" · ")
}

/// Seconds since the epoch halfway between two readings of this Mac's clock.
fn midpoint(before: SystemTime, after: SystemTime) -> f64 {
    let at = |t: SystemTime| {
        t.duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64())
    };
    f64::midpoint(at(before), at(after))
}

/// How far the server's clock is from this Mac's: within a second matches.
fn clock_detail(skew: f64) -> String {
    let off = skew.abs();
    if off < 1.0 {
        "matches this Mac's clock (within a second)".to_owned()
    } else {
        format!(
            "server clock_timestamp() is {off:.1} s {} this Mac",
            if skew < 0.0 { "behind" } else { "ahead of" }
        )
    }
}

const fn yes(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

fn timed_out() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::TimedOut, "connection timed out")
}

impl From<DialError> for Error {
    fn from(error: DialError) -> Self {
        match error {
            DialError::Network(error) => Self::Network(Box::new(error)),
            DialError::Ssh(failure) => Self::Ssh(Box::new(failure)),
        }
    }
}

/// What this login can see, and what each rests on.
fn reach<'v>(
    version: Version,
    monitor: bool,
    create: bool,
    installed: impl Fn(&str) -> Option<&'v str>,
) -> Vec<Reach> {
    let line = |ok: bool, what: &str, because: String| Reach {
        level: if ok { Level::Ok } else { Level::Note },
        what: what.into(),
        because: because.into(),
    };
    let extension = |name: &str, missing: &str| {
        installed(name).map_or_else(
            || (false, format!("{name} not installed: {missing}")),
            |v| (true, format!("{name} {v}")),
        )
    };
    let (statements, statements_why) = extension(
        "pg_stat_statements",
        "the Optimise screens can't rank queries",
    );
    let (tuple, tuple_why) = extension("pgstattuple", "bloat is estimated");
    let (hypo, hypo_why) = extension("hypopg", "index what-if estimates are marked rough");
    let io = version >= Version::new(16, 0);
    vec![
        line(
            true,
            "Sizes, columns, indexes, constraints",
            "the catalog".to_owned(),
        ),
        line(
            monitor,
            "Every role's queries and sessions",
            if monitor {
                "pg_monitor".to_owned()
            } else {
                "only your own: every role's needs pg_monitor".to_owned()
            },
        ),
        line(statements, "Query statistics", statements_why),
        line(tuple, "Exact bloat", tuple_why),
        line(hypo, "Index what-if", hypo_why),
        line(
            create,
            "Create and alter objects",
            if create {
                "CREATE on schema public".to_owned()
            } else {
                "no CREATE on schema public".to_owned()
            },
        ),
        line(
            io,
            "IO by backend",
            if io {
                format!("pg_stat_io, PostgreSQL {version}")
            } else {
                "pg_stat_io needs PostgreSQL 16".to_owned()
            },
        ),
    ]
}
