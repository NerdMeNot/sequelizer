//! The Admin surface's reads and actions on Postgres: sessions and what
//! they wait on (`pg_stat_activity`, `pg_blocking_pids`), and cancelling
//! or ending one (`pg_cancel_backend`, `pg_terminate_backend`).
//!
//! Admin reads statistics and the catalog only: no table row is read.
//! Admin runs on a connection of its own, so a stuck query in the
//! person's session never holds up the screen meant to unstick it.

use sequelizer_engine::Version;
use sequelizer_engine::admin::{
    Access, Activity, Applies, Area, AreaKey, Level, Rights, Session, Signal, State,
};
use tokio_postgres::Row;
use tokio_postgres::types::Type;

use crate::overview::seconds;
use crate::table::unsigned;
use crate::{Error, Result, Server};

/// The most sessions listed. More are counted, not drawn.
const LISTED: i64 = 200;

/// Every client session on this database worth showing: those not idle,
/// and any session (here or on another database) others wait on; with
/// `$2`, the idle ones too. Waits are followed only for sessions waiting
/// on a lock: `pg_blocking_pids` reads the lock table each time it is
/// called. What a hidden session waits for isn't told, but any login may
/// see in the lock table that it does.
///
/// Without `pg_read_all_stats` the server hides another login's state and
/// kind of session, but not its database: a hidden session with a login
/// on this database is a client's (a background worker has no database).
const SESSIONS: &str = "WITH s AS (
        SELECT a.pid, a.datname, a.usename::text AS usename, a.application_name,
               pg_catalog.host(a.client_addr) AS client, a.state,
               extract(epoch FROM pg_catalog.now() - a.xact_start)::float8 AS xact_for,
               extract(epoch FROM pg_catalog.now() - a.state_change)::float8 AS state_for,
               a.wait_event_type, a.wait_event,
               CASE WHEN a.wait_event_type = 'Lock'
                      OR (a.backend_type IS NULL
                          AND a.pid IN (SELECT l.pid FROM pg_catalog.pg_locks l
                                         WHERE NOT l.granted))
                 THEN pg_catalog.pg_blocking_pids(a.pid) ELSE '{}'::int4[] END AS blocked_by,
               CASE WHEN a.query <> '<insufficient privilege>'
                 THEN pg_catalog.left(a.query, 1000) END AS query,
               COALESCE(r.rolsuper, false) AS superuser,
               a.usesysid, a.backend_start
        FROM pg_catalog.pg_stat_activity a
        LEFT JOIN pg_catalog.pg_roles r ON r.oid = a.usesysid
        WHERE (a.backend_type = 'client backend'
               OR (a.backend_type IS NULL AND a.usename IS NOT NULL
                   AND a.datname = pg_catalog.current_database()))
          AND a.pid <> pg_catalog.pg_backend_pid()),
     held AS (SELECT DISTINCT pg_catalog.unnest(s.blocked_by) AS pid FROM s),
     me AS (SELECT r.rolsuper FROM pg_catalog.pg_roles r WHERE r.rolname = current_user)
     SELECT s.pid, s.usename, s.application_name, s.client, s.state, s.xact_for, s.state_for,
            s.wait_event_type, s.wait_event, s.blocked_by, s.query, s.superuser,
            CASE WHEN (SELECT me.rolsuper FROM me) THEN true
                 WHEN s.superuser THEN false
                 ELSE pg_catalog.pg_has_role(s.usesysid, 'USAGE')
                   OR pg_catalog.pg_has_role('pg_signal_backend', 'USAGE') END,
            -- The login's default for new sessions, most specific first:
            -- login on this database, login, this database.
            (SELECT pg_catalog.split_part(x, '=', 2)
               FROM pg_catalog.pg_db_role_setting d,
                    pg_catalog.unnest(d.setconfig) x
              WHERE d.setrole IN (s.usesysid, 0)
                AND d.setdatabase IN (0, (SELECT b.oid FROM pg_catalog.pg_database b
                                           WHERE b.datname = pg_catalog.current_database()))
                AND pg_catalog.split_part(x, '=', 1) = 'idle_in_transaction_session_timeout'
              ORDER BY d.setrole = 0, d.setdatabase = 0
              LIMIT 1),
            pg_catalog.date_part('epoch', s.backend_start)::int8,
            s.application_name = 'Sequelizer' AND s.usename = current_user
     FROM s
     WHERE (s.datname = pg_catalog.current_database() AND ($2 OR s.state IS DISTINCT FROM 'idle'))
        OR s.pid IN (SELECT held.pid FROM held)
     ORDER BY s.xact_for DESC NULLS LAST, s.pid
     LIMIT $1";

/// Client sessions on the server, idle ones on this database, the
/// server's limit, and whether this login sees every session's query.
const COUNTS: &str = "SELECT
        pg_catalog.count(*)::int8,
        pg_catalog.count(*) FILTER (WHERE a.datname = pg_catalog.current_database()
                                      AND a.state = 'idle')::int8,
        pg_catalog.current_setting('max_connections')::int8,
        pg_catalog.pg_has_role('pg_read_all_stats', 'USAGE')
     FROM pg_catalog.pg_stat_activity a
     WHERE (a.backend_type = 'client backend'
            OR (a.backend_type IS NULL AND a.usename IS NOT NULL
                AND a.datname = pg_catalog.current_database()))
       AND a.pid <> pg_catalog.pg_backend_pid()";

/// The login's rights that decide what Admin offers: superuser, create
/// roles, the predefined roles it has the rights of (`NULL` where the
/// server has no such role), and how many tables it owns.
const ACCESS: &str = "SELECT current_user::text, r.rolsuper, r.rolcreaterole,
        (SELECT pg_catalog.pg_has_role(g.oid, 'USAGE') FROM pg_catalog.pg_roles g
         WHERE g.rolname = 'pg_read_all_stats'),
        (SELECT pg_catalog.pg_has_role(g.oid, 'USAGE') FROM pg_catalog.pg_roles g
         WHERE g.rolname = 'pg_signal_backend'),
        (SELECT pg_catalog.pg_has_role(g.oid, 'USAGE') FROM pg_catalog.pg_roles g
         WHERE g.rolname = 'pg_read_all_settings'),
        (SELECT pg_catalog.pg_has_role(g.oid, 'USAGE') FROM pg_catalog.pg_roles g
         WHERE g.rolname = 'pg_maintain'),
        (SELECT pg_catalog.count(*) FROM pg_catalog.pg_class c
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relkind IN ('r', 'p', 'm')
           AND n.nspname NOT IN ('pg_catalog', 'information_schema')
           AND n.nspname !~ '^pg_(toast|temp_|toast_temp_)'
           AND pg_catalog.pg_has_role(c.relowner, 'USAGE'))::int8
     FROM pg_catalog.pg_roles r WHERE r.rolname = current_user";

const CANCEL: &str = "SELECT pg_catalog.pg_cancel_backend($1)";
const TERMINATE: &str = "SELECT pg_catalog.pg_terminate_backend($1)";

/// What became of a signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signalled {
    /// The server sent it.
    Sent,
    /// No such session any more: it ended on its own first.
    Gone,
}

/// The statement a signal runs, as the person is shown it before it runs
/// and as the audit log keeps it.
#[must_use]
pub fn signal_sql(signal: Signal, pid: i32) -> String {
    match signal {
        Signal::Cancel => format!("SELECT pg_cancel_backend({pid});"),
        Signal::Terminate => format!("SELECT pg_terminate_backend({pid});"),
    }
}

/// A login's rights, as read.
#[derive(Debug, Clone, Copy, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent grants, each deciding one area"
)]
struct Grants {
    superuser: bool,
    create_role: bool,
    read_all_stats: bool,
    signal_backend: bool,
    read_all_settings: bool,
    /// `None` before PostgreSQL 17, which has no `pg_maintain`.
    maintain: Option<bool>,
    owns: u64,
}

/// The statement that sets `minutes` of idle-in-transaction timeout for
/// new sessions, as the person is shown it.
#[must_use]
pub fn idle_timeout_sql(applies: &Applies, database: &str, minutes: u32) -> String {
    let target = match applies {
        Applies::Login(login) => format!("ROLE {}", crate::quote::quote_ident(login)),
        Applies::Database => format!("DATABASE {}", crate::quote::quote_ident(database)),
    };
    format!("ALTER {target} SET idle_in_transaction_session_timeout = '{minutes}min';")
}

/// What would let `me` set the timeout after the server refused it, for
/// a login whose access reads as full: from 16 a CREATEROLE login alters
/// only roles it holds WITH ADMIN OPTION, and only a database's owner or a
/// superuser sets a default for the whole database. The grant names
/// neither INHERIT nor SET, so `me` gains the right to manage the role,
/// not its privileges.
#[must_use]
pub fn idle_timeout_refused(applies: &Applies, me: &str, database: &str) -> String {
    let quote = crate::quote::quote_ident;
    match applies {
        Applies::Login(login) => format!(
            "To allow it, a superuser can run GRANT {} TO {} WITH ADMIN OPTION, INHERIT FALSE, SET FALSE; \
             it lets {me} manage {login} without taking on its access.",
            quote(login),
            quote(me),
        ),
        Applies::Database => format!(
            "Only {}'s owner or a superuser sets a default for the whole database: \
             set it for the one login instead, or ask them.",
            quote(database),
        ),
    }
}

/// The statement that takes it away again.
#[must_use]
pub fn idle_timeout_undo_sql(applies: &Applies, database: &str) -> String {
    let target = match applies {
        Applies::Login(login) => format!("ROLE {}", crate::quote::quote_ident(login)),
        Applies::Database => format!("DATABASE {}", crate::quote::quote_ident(database)),
    };
    format!("ALTER {target} RESET idle_in_transaction_session_timeout;")
}

impl Server {
    /// What this login may see and do on the Admin surface. One round
    /// trip; read when Admin opens and when the person checks again.
    pub async fn access(&self) -> Result<Access> {
        let row = self
            .guarded(async { Ok(self.client.query_typed(ACCESS, &[]).await?) })
            .await?;
        let row = row
            .first()
            .ok_or_else(|| Error::Unexpected("no role for the current login".into()))?;
        let login: String = row.try_get(0)?;
        let flag =
            |i: usize| -> Result<bool> { Ok(row.try_get::<_, Option<bool>>(i)?.unwrap_or(false)) };
        let grants = Grants {
            superuser: flag(1)?,
            create_role: flag(2)?,
            read_all_stats: flag(3)?,
            signal_backend: flag(4)?,
            read_all_settings: flag(5)?,
            maintain: row.try_get(6)?,
            owns: unsigned(row.try_get(7)?).unwrap_or(0),
        };
        Ok(access(&login, grants, self.version()))
    }

    /// Sets `minutes` of idle-in-transaction timeout for new sessions of
    /// one login or of this database. The server decides whether this
    /// login may: an error says why not.
    pub async fn set_idle_timeout(
        &self,
        applies: &Applies,
        database: &str,
        minutes: u32,
    ) -> Result<()> {
        let sql = idle_timeout_sql(applies, database, minutes);
        self.client.batch_execute(&sql).await?;
        Ok(())
    }

    /// The sessions on this database, and the server's counts. One round
    /// trip.
    pub async fn activity(&self) -> Result<Activity> {
        self.guarded(self.sessions(false)).await
    }

    /// The same, with the `idle` ones on this database if they are wanted.
    pub(crate) async fn sessions(&self, idle: bool) -> Result<Activity> {
        let limit = LISTED + 1;
        let by: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 2] =
            [(&limit, Type::INT8), (&idle, Type::BOOL)];
        let (sessions, counts) = tokio::try_join!(
            self.client.query_typed(SESSIONS, &by),
            self.client.query_typed(COUNTS, &[]),
        )?;
        let counts = counts
            .first()
            .ok_or_else(|| Error::Unexpected("no session counts".into()))?;
        let more = sessions.len() > usize::try_from(LISTED).unwrap_or(usize::MAX);
        let sessions = sessions
            .iter()
            .take(usize::try_from(LISTED).unwrap_or(usize::MAX))
            .map(read_session)
            .collect::<Result<_>>()?;
        Ok(Activity {
            sessions,
            idle: unsigned(counts.try_get(1)?).unwrap_or(0),
            total: unsigned(counts.try_get(0)?).unwrap_or(0),
            max: unsigned(counts.try_get(2)?).unwrap_or(0),
            sees_all: counts.try_get(3)?,
            more,
        })
    }

    /// Cancels session `pid`'s statement or ends the session. The server
    /// decides whether this login may: an error says why not.
    pub async fn signal(&self, pid: i32, signal: Signal) -> Result<Signalled> {
        let sql = match signal {
            Signal::Cancel => CANCEL,
            Signal::Terminate => TERMINATE,
        };
        let rows = self.client.query_typed(sql, &[(&pid, Type::INT4)]).await?;
        let sent = rows
            .first()
            .map(|row| row.try_get::<_, Option<bool>>(0))
            .transpose()?
            .flatten()
            .unwrap_or(false);
        Ok(if sent {
            Signalled::Sent
        } else {
            Signalled::Gone
        })
    }
}

fn read_session(row: &Row) -> Result<Session> {
    let state = match row.try_get::<_, Option<&str>>(4)? {
        None => State::Hidden,
        Some("active") => State::Active,
        Some("idle") => State::Idle,
        Some("idle in transaction") => State::IdleInTransaction,
        Some("idle in transaction (aborted)") => State::Aborted,
        Some(_) => State::Other,
    };
    let waiting = match (
        row.try_get::<_, Option<&str>>(7)?,
        row.try_get::<_, Option<&str>>(8)?,
    ) {
        (Some(kind), Some(event)) => Some(format!("{kind}: {event}").into()),
        (Some(kind), None) => Some(kind.into()),
        _ => None,
    };
    Ok(Session {
        pid: row.try_get(0)?,
        user: row
            .try_get::<_, Option<String>>(1)?
            .unwrap_or_default()
            .into(),
        application: row
            .try_get::<_, Option<String>>(2)?
            .unwrap_or_default()
            .into(),
        client: row.try_get::<_, Option<String>>(3)?.map(Into::into),
        state,
        transaction_for: seconds(row.try_get(5)?),
        state_for: seconds(row.try_get(6)?),
        waiting,
        blocked_by: row
            .try_get::<_, Option<Vec<i32>>>(9)?
            .unwrap_or_default()
            .into(),
        query: row.try_get::<_, Option<String>>(10)?.map(Into::into),
        superuser: row.try_get(11)?,
        may_signal: row.try_get::<_, Option<bool>>(12)?.unwrap_or(false),
        idle_timeout: row
            .try_get::<_, Option<String>>(13)?
            .filter(|t| t != "0")
            .map(Into::into),
        since: row.try_get(14)?,
        ours: row.try_get::<_, Option<bool>>(15)?.unwrap_or(false),
    })
}

/// An area as the person reads it.
fn area(key: AreaKey, level: Level, sees: &str, needs: Option<String>) -> Area {
    Area {
        key,
        level,
        sees: sees.into(),
        needs: needs.map(Into::into),
    }
}

/// Each area of Admin, worded for this login from its grants. `role` is
/// the login as SQL, for the statements a DBA would run.
fn access(login: &str, g: Grants, version: Version) -> Access {
    let role = crate::quote::quote_ident(login);
    let monitor = format!("GRANT pg_monitor TO {role};");
    let (rights, because) = if g.superuser {
        (Rights::Superuser, format!("{login} is a superuser"))
    } else if g.signal_backend {
        (
            Rights::Others,
            format!("{login} has the rights of pg_signal_backend"),
        )
    } else {
        (Rights::Own, String::new())
    };
    let (sessions, replication) = if g.read_all_stats {
        (
            area(
                AreaKey::Sessions,
                Level::Full,
                "Every session's query, state and wait.",
                None,
            ),
            area(
                AreaKey::Replication,
                Level::Full,
                "Replicas and how far behind each is.",
                None,
            ),
        )
    } else {
        (
            area(
                AreaKey::Sessions,
                Level::Partly,
                "Its own sessions in full; others' with their login and application, but no \
                 query, state or wait, so chains of waits can't be followed.",
                Some(monitor.clone()),
            ),
            area(
                AreaKey::Replication,
                Level::Partly,
                "Whether a replica is connected, not how far behind it is.",
                Some(monitor),
            ),
        )
    };
    let end = match rights {
        Rights::Superuser => area(AreaKey::EndSession, Level::Full, "Any session.", None),
        Rights::Others => area(
            AreaKey::EndSession,
            Level::Full,
            "Any session but a superuser's.",
            None,
        ),
        Rights::Own => area(
            AreaKey::EndSession,
            Level::Partly,
            "Its own login's sessions only. For others the button is replaced by the reason.",
            Some(format!("GRANT pg_signal_backend TO {role};")),
        ),
    };
    let roles = if g.superuser || g.create_role {
        area(
            AreaKey::Roles,
            Level::Full,
            "Roles, memberships and grants; create and change roles.",
            None,
        )
    } else {
        area(
            AreaKey::Roles,
            Level::Read,
            "Roles, memberships and grants.",
            Some(format!(
                "ALTER ROLE {role} CREATEROLE; (run by a superuser)"
            )),
        )
    };
    Access {
        login: login.into(),
        rights,
        because: because.into(),
        areas: vec![
            sessions,
            end,
            maintenance(&role, g),
            settings(&role, g, version),
            roles,
            replication,
            area(
                AreaKey::Freeze,
                Level::Full,
                "Table ages and dead rows, for every table.",
                None,
            ),
        ],
    }
}

/// Vacuum, analyze and reindex: any table with `pg_maintain` (17+) or as
/// a superuser, else only the tables it owns.
fn maintenance(role: &str, g: Grants) -> Area {
    let needs = if g.maintain.is_some() {
        format!("GRANT pg_maintain TO {role};")
    } else {
        "a table's owner or a superuser (PostgreSQL 17 adds pg_maintain)".to_owned()
    };
    if g.superuser || g.maintain == Some(true) {
        area(
            AreaKey::Maintenance,
            Level::Full,
            "Vacuum, analyze and reindex any table.",
            None,
        )
    } else if g.owns > 0 {
        let owned = if g.owns == 1 {
            "one table".to_owned()
        } else {
            format!("{} tables", g.owns)
        };
        area(
            AreaKey::Maintenance,
            Level::Partly,
            &format!("The {owned} it owns; for the rest, what needs doing without Run."),
            Some(needs),
        )
    } else {
        area(
            AreaKey::Maintenance,
            Level::No,
            "What needs doing, without Run.",
            Some(needs),
        )
    }
}

/// Server settings: read by anyone, changed by a superuser or, from 15,
/// a login granted the setting.
fn settings(role: &str, g: Grants, version: Version) -> Area {
    if g.superuser {
        return area(
            AreaKey::Settings,
            Level::Full,
            "Every setting, and changing them.",
            None,
        );
    }
    let sees = if g.read_all_settings {
        "Every setting and its default."
    } else {
        "Every setting and its default, but a few kept from logins without \
         pg_read_all_settings (file paths and the like)."
    };
    let needs = if version >= Version::new(15, 0) {
        format!("GRANT ALTER SYSTEM ON PARAMETER <name> TO {role}; for each setting")
    } else {
        "a superuser (PostgreSQL 15 adds a grant per setting)".to_owned()
    };
    area(AreaKey::Settings, Level::Read, sees, Some(needs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_timeout_names_the_grant_that_allows_it_or_who_may() {
        let one = idle_timeout_refused(&Applies::Login("app".into()), "srini", "shop");
        assert!(
            one.contains(r#"GRANT "app" TO "srini" WITH ADMIN OPTION, INHERIT FALSE, SET FALSE;"#),
            "{one}"
        );
        let all = idle_timeout_refused(&Applies::Database, "srini", "shop");
        assert!(all.contains(r#""shop"'s owner or a superuser"#), "{all}");
        assert!(!all.contains("GRANT"));
    }

    #[test]
    fn a_plain_login_is_told_each_grant_and_a_superuser_none() {
        let plain = access("srini_ro", Grants::default(), Version::new(16, 4));
        assert!(plain.limited());
        assert_eq!(plain.rights, Rights::Own);
        let needs = |key| plain.area(key).and_then(|a| a.needs.as_deref());
        assert_eq!(
            needs(AreaKey::Sessions),
            Some("GRANT pg_monitor TO \"srini_ro\";")
        );
        assert_eq!(
            needs(AreaKey::EndSession),
            Some("GRANT pg_signal_backend TO \"srini_ro\";")
        );
        assert_eq!(plain.area(AreaKey::Maintenance).unwrap().level, Level::No);
        assert!(
            needs(AreaKey::Maintenance)
                .unwrap()
                .contains("PostgreSQL 17")
        );
        assert!(
            needs(AreaKey::Settings)
                .unwrap()
                .starts_with("GRANT ALTER SYSTEM")
        );
        assert_eq!(needs(AreaKey::Freeze), None);

        let on_14 = access("srini_ro", Grants::default(), Version::new(14, 12));
        assert!(
            on_14
                .area(AreaKey::Settings)
                .unwrap()
                .needs
                .as_deref()
                .unwrap()
                .starts_with("a superuser")
        );

        let on_17 = access(
            "srini_ro",
            Grants {
                maintain: Some(false),
                owns: 3,
                ..Grants::default()
            },
            Version::new(17, 0),
        );
        let maintenance = on_17.area(AreaKey::Maintenance).unwrap();
        assert_eq!(maintenance.level, Level::Partly);
        assert!(maintenance.sees.starts_with("The 3 tables it owns"));
        assert_eq!(
            maintenance.needs.as_deref(),
            Some("GRANT pg_maintain TO \"srini_ro\";")
        );

        let dba = access(
            "srini_rw",
            Grants {
                signal_backend: true,
                read_all_stats: true,
                ..Grants::default()
            },
            Version::new(16, 4),
        );
        assert_eq!(dba.rights, Rights::Others);
        assert_eq!(
            &*dba.because,
            "srini_rw has the rights of pg_signal_backend"
        );

        let superuser = access(
            "postgres",
            Grants {
                superuser: true,
                read_all_stats: true,
                ..Grants::default()
            },
            Version::new(16, 4),
        );
        assert!(!superuser.limited());
    }

    #[test]
    fn a_timeout_names_its_login_or_database_quoted() {
        assert_eq!(
            idle_timeout_sql(&Applies::Login("admin dashboard".into()), "orders", 5),
            "ALTER ROLE \"admin dashboard\" SET idle_in_transaction_session_timeout = '5min';"
        );
        assert_eq!(
            idle_timeout_undo_sql(&Applies::Database, "orders"),
            "ALTER DATABASE \"orders\" RESET idle_in_transaction_session_timeout;"
        );
    }

    #[test]
    fn a_signal_is_shown_as_the_statement_it_runs() {
        assert_eq!(
            signal_sql(Signal::Terminate, 4121),
            "SELECT pg_terminate_backend(4121);"
        );
        assert_eq!(
            signal_sql(Signal::Cancel, 7),
            "SELECT pg_cancel_backend(7);"
        );
    }
}
