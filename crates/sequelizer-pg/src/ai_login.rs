//! The AI's own login: a PostgreSQL role that can read the schemas the
//! person chose and nothing else.
//!
//! The read-only session in [`crate::ai`] stops what the AI's SQL can do.
//! This login stops what the AI's *connection* can do, even if Sequelizer
//! has a bug: no writes granted, no roles that act on the server, no
//! objects owned, read-only by default, with timeouts set on the role.
//!
//! - [`Server::plan_ai_login`] writes the SQL to create or update the
//!   login. Creating a role is an Admin action: the person reviews it and
//!   runs it with [`Server::apply_ai_login`], or hands [`AiLoginPlan::shown`]
//!   to whoever can. The password is sent only as a SCRAM-SHA-256 verifier,
//!   and the text shown or logged has even that replaced.
//! - [`AiServer::connect`] logs in as the AI, asks the server what this
//!   login can do, and refuses it if it can do more than read.

use std::fmt;

use tokio_postgres::types::Type;

use crate::ai::{AiSession, Limits, Refused};
use crate::{ConnectOptions, Error, Result, Server};

/// What the AI's login may read, and its limits.
#[derive(Debug, Clone, Copy)]
pub struct AiLoginSpec<'a> {
    pub role: &'a str,
    pub schemas: &'a [&'a str],
    /// Connections the AI may hold at once.
    pub connection_limit: u16,
    /// Set on the role too, so they hold even outside Sequelizer's session.
    pub limits: Limits,
}

impl<'a> AiLoginSpec<'a> {
    /// Role `sequelizer_ai`, two connections, the default [`Limits`].
    #[must_use]
    pub fn new(schemas: &'a [&'a str]) -> Self {
        Self {
            role: "sequelizer_ai",
            schemas,
            connection_limit: 2,
            limits: Limits::default(),
        }
    }

    #[must_use]
    pub const fn with_role(self, role: &'a str) -> Self {
        Self { role, ..self }
    }
}

/// One statement of a plan: what runs, and what a person sees.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Statement {
    pub(crate) run: Box<str>,
    /// Set when `run` holds a password verifier.
    pub(crate) shown: Option<Box<str>>,
}

/// The SQL that creates or updates the AI's login.
#[derive(Clone, PartialEq, Eq)]
pub struct AiLoginPlan {
    statements: Box<[Statement]>,
    creates: bool,
}

impl fmt::Debug for AiLoginPlan {
    /// Never prints the verifier.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AiLoginPlan")
            .field("creates", &self.creates)
            .field("shown", &self.shown())
            .finish_non_exhaustive()
    }
}

impl AiLoginPlan {
    /// Whether the role is new, rather than an update of an existing one.
    #[must_use]
    pub const fn creates(&self) -> bool {
        self.creates
    }

    /// The SQL for a person to read, and for the audit log: one statement
    /// per line, with the password verifier replaced by `'…'`.
    #[must_use]
    pub fn shown(&self) -> String {
        self.statements.iter().fold(String::new(), |mut text, s| {
            text.push_str(s.shown.as_deref().unwrap_or(&s.run));
            text.push_str(
                ";
",
            );
            text
        })
    }

    /// The SQL for someone else to run, such as a DBA: the whole plan in
    /// one transaction, as [`Server::apply_ai_login`] runs it. It carries
    /// the password's SCRAM verifier, which is what the server keeps; never
    /// the password itself. Hand it over, don't log it: logs get
    /// [`AiLoginPlan::shown`].
    #[must_use]
    pub fn for_dba(&self) -> String {
        let body = self.statements.iter().fold(String::new(), |mut text, s| {
            text.push_str(&s.run);
            text.push_str(";\n");
            text
        });
        format!("BEGIN;\n{APPLY_LOCK};\n{body}COMMIT;\n")
    }
}

/// Taken by every run of a plan, here or by a DBA: grants rewrite shared
/// catalog rows (the database's ACL), and two at once fail with "tuple
/// concurrently updated". The lock makes the second wait; it is released
/// at commit.
const APPLY_LOCK: &str =
    "SELECT pg_catalog.pg_advisory_xact_lock(pg_catalog.hashtext('sequelizer.ai_login'))";

/// Something the AI's login can do beyond reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginProblem {
    Superuser,
    CreatesRoles,
    CreatesDatabases,
    Replication,
    BypassesRowSecurity,
    /// A member of a role that can do more than read (or of a built-in role
    /// that acts on the server, such as `pg_signal_backend`).
    MemberOf(Box<str>),
    /// Holds INSERT, UPDATE, DELETE or TRUNCATE on this many tables.
    Writes {
        tables: u64,
    },
    /// Owns this many tables or schemas, so could alter or drop them.
    Owns {
        objects: u64,
    },
    /// Sessions are not read-only by default.
    NotReadOnly,
    /// May create schemas in this database.
    CreatesSchemas,
    /// May create objects in this schema. Only a warning: PostgreSQL 14
    /// lets everyone create in `public`, and changing that affects every
    /// login. The AI's read-only transactions cannot create anything.
    CreatesIn(Box<str>),
}

impl LoginProblem {
    /// Whether the AI must not use this login until it is fixed.
    #[must_use]
    pub const fn blocks(&self) -> bool {
        !matches!(self, Self::CreatesIn(_))
    }
}

impl fmt::Display for LoginProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Superuser => f.write_str("it is a superuser"),
            Self::CreatesRoles => f.write_str("it can create roles"),
            Self::CreatesDatabases => f.write_str("it can create databases"),
            Self::Replication => f.write_str("it can start replication"),
            Self::BypassesRowSecurity => f.write_str("it bypasses row-level security"),
            Self::MemberOf(role) => write!(f, "it is a member of {role}"),
            Self::Writes { tables } => write!(f, "it can change rows in {tables} tables"),
            Self::Owns { objects } => write!(f, "it owns {objects} tables or schemas"),
            Self::NotReadOnly => f.write_str("its sessions are not read-only by default"),
            Self::CreatesSchemas => f.write_str("it can create schemas"),
            Self::CreatesIn(schema) => write!(f, "it can create objects in schema {schema}"),
        }
    }
}

/// Every problem, for an error message.
pub(crate) fn list(problems: &[LoginProblem]) -> String {
    problems
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

/// Built-in roles that act on the server or reach past the chosen schemas.
const POWERFUL_ROLES: &str = "'pg_signal_backend', 'pg_read_server_files', 'pg_write_server_files', \
     'pg_execute_server_program', 'pg_read_all_data', 'pg_write_all_data', 'pg_monitor', \
     'pg_read_all_stats', 'pg_read_all_settings', 'pg_stat_scan_tables', 'pg_checkpoint', \
     'pg_maintain', 'pg_use_reserved_connections', 'pg_create_subscription', 'pg_database_owner'";

const CURRENT_GRANTS: &str = "SELECT current_database()::text,
        EXISTS (SELECT 1 FROM pg_catalog.pg_roles WHERE rolname = $1),
        ARRAY(
            SELECT n.nspname::text FROM pg_catalog.pg_namespace n
            WHERE n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'
              AND EXISTS (SELECT 1 FROM pg_catalog.pg_roles WHERE rolname = $1)
              AND EXISTS (
                  SELECT 1 FROM pg_catalog.pg_class c
                  WHERE c.relnamespace = n.oid AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
                    AND pg_catalog.has_table_privilege($1, c.oid, 'SELECT'))
            ORDER BY 1)";

fn problems_query() -> String {
    format!(
        "SELECT r.rolsuper, r.rolcreaterole, r.rolcreatedb, r.rolreplication, r.rolbypassrls,
            pg_catalog.current_setting('default_transaction_read_only') = 'on',
            ARRAY(
                SELECT b.rolname::text FROM pg_catalog.pg_roles b
                WHERE b.oid <> r.oid AND pg_catalog.pg_has_role(r.oid, b.oid, 'MEMBER')
                  AND (b.rolsuper OR b.rolcreaterole OR b.rolcreatedb OR b.rolreplication
                       OR b.rolbypassrls OR b.rolname IN ({POWERFUL_ROLES}))
                ORDER BY 1),
            (SELECT count(*) FROM pg_catalog.pg_class c
             WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f') AND c.relpersistence <> 't'
               AND c.relnamespace NOT IN ('pg_catalog'::regnamespace, 'information_schema'::regnamespace)
               AND (pg_catalog.has_table_privilege(c.oid, 'INSERT')
                    OR pg_catalog.has_table_privilege(c.oid, 'UPDATE')
                    OR pg_catalog.has_table_privilege(c.oid, 'DELETE')
                    OR pg_catalog.has_table_privilege(c.oid, 'TRUNCATE'))),
            (SELECT count(*) FROM pg_catalog.pg_class c WHERE c.relowner = r.oid)
              + (SELECT count(*) FROM pg_catalog.pg_namespace n WHERE n.nspowner = r.oid),
            pg_catalog.has_database_privilege(pg_catalog.current_database(), 'CREATE'),
            ARRAY(
                SELECT n.nspname::text FROM pg_catalog.pg_namespace n
                WHERE n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'
                  AND pg_catalog.has_schema_privilege(n.oid, 'CREATE')
                ORDER BY 1)
         FROM pg_catalog.pg_roles r WHERE r.rolname = current_user"
    )
}

impl Server {
    /// The SQL that makes `spec.role` a login that can read `spec.schemas`
    /// and nothing more: created if missing, otherwise brought in line,
    /// including taking away schemas no longer chosen. Reads the current
    /// grants; changes nothing.
    pub async fn plan_ai_login(
        &self,
        spec: &AiLoginSpec<'_>,
        password: &str,
    ) -> Result<AiLoginPlan> {
        let row = self
            .client
            .query_typed_one(CURRENT_GRANTS, &[(&spec.role, Type::TEXT)])
            .await?;
        let database: &str = row.try_get(0)?;
        let exists: bool = row.try_get(1)?;
        let granted: Vec<&str> = row.try_get(2)?;
        Ok(plan(spec, password, database, exists, &granted))
    }

    /// Runs a plan in one transaction, as the person connected. This is an
    /// Admin action: record it in the audit log with [`AiLoginPlan::shown`].
    pub async fn apply_ai_login(&mut self, plan: &AiLoginPlan) -> Result<()> {
        let tx = self.client.transaction().await?;
        tx.batch_execute(APPLY_LOCK).await?;
        for statement in &plan.statements {
            tx.batch_execute(&statement.run).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Whether the login this connection uses may create roles, and so
    /// run a plan from [`Server::plan_ai_login`] itself.
    pub async fn can_create_roles(&self) -> Result<bool> {
        let row = self
            .client
            .query_typed_one(
                "SELECT r.rolsuper OR r.rolcreaterole
                 FROM pg_catalog.pg_roles r WHERE r.rolname = current_user",
                &[],
            )
            .await?;
        Ok(row.try_get(0)?)
    }

    /// What the login this connection uses can do beyond reading.
    pub async fn ai_login_problems(&self) -> Result<Vec<LoginProblem>> {
        let row = self.client.query_typed_one(&problems_query(), &[]).await?;
        let flags = [
            (row.try_get::<_, bool>(0)?, LoginProblem::Superuser),
            (row.try_get(1)?, LoginProblem::CreatesRoles),
            (row.try_get(2)?, LoginProblem::CreatesDatabases),
            (row.try_get(3)?, LoginProblem::Replication),
            (row.try_get(4)?, LoginProblem::BypassesRowSecurity),
            (!row.try_get::<_, bool>(5)?, LoginProblem::NotReadOnly),
            (row.try_get(9)?, LoginProblem::CreatesSchemas),
        ];
        let members: Vec<&str> = row.try_get(6)?;
        let writes = count(row.try_get(7)?)?;
        let owns = count(row.try_get(8)?)?;
        let creates_in: Vec<&str> = row.try_get(10)?;
        Ok(flags
            .into_iter()
            .filter_map(|(present, problem)| present.then_some(problem))
            .chain(
                members
                    .into_iter()
                    .map(|r| LoginProblem::MemberOf(r.into())),
            )
            .chain((writes > 0).then_some(LoginProblem::Writes { tables: writes }))
            .chain((owns > 0).then_some(LoginProblem::Owns { objects: owns }))
            .chain(
                creates_in
                    .into_iter()
                    .map(|s| LoginProblem::CreatesIn(s.into())),
            )
            .collect())
    }
}

fn count(n: i64) -> Result<u64> {
    u64::try_from(n).map_err(|_| Error::Unexpected(format!("a count of {n}").into()))
}

fn plan(
    spec: &AiLoginSpec<'_>,
    password: &str,
    database: &str,
    exists: bool,
    granted: &[&str],
) -> AiLoginPlan {
    let role = quote_ident(spec.role);
    let verifier = postgres_protocol::password::scram_sha_256(password.as_bytes());
    let attributes = format!(
        "LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS CONNECTION LIMIT {}",
        spec.connection_limit
    );
    let verb = if exists { "ALTER" } else { "CREATE" };
    let login = Statement {
        run: format!(
            "{verb} ROLE {role} WITH {attributes} PASSWORD {}",
            quote_literal(&verifier)
        )
        .into(),
        shown: Some(format!("{verb} ROLE {role} WITH {attributes} PASSWORD '…'").into()),
    };
    let millis = |d: std::time::Duration| quote_literal(&format!("{}ms", d.as_millis()));
    let settings = [
        format!("ALTER ROLE {role} SET default_transaction_read_only = on"),
        format!(
            "ALTER ROLE {role} SET statement_timeout = {}",
            millis(spec.limits.statement_timeout)
        ),
        format!(
            "ALTER ROLE {role} SET lock_timeout = {}",
            millis(spec.limits.lock_timeout)
        ),
        format!(
            "ALTER ROLE {role} SET idle_in_transaction_session_timeout = {}",
            millis(spec.limits.statement_timeout)
        ),
        format!(
            "GRANT CONNECT ON DATABASE {} TO {role}",
            quote_ident(database)
        ),
    ];
    let taken_away = granted.iter().filter(|s| !spec.schemas.contains(s)).flat_map(|schema| {
        let schema = quote_ident(schema);
        [
            format!("ALTER DEFAULT PRIVILEGES IN SCHEMA {schema} REVOKE SELECT ON TABLES FROM {role}"),
            format!("REVOKE SELECT ON ALL TABLES IN SCHEMA {schema} FROM {role}"),
            format!("REVOKE USAGE ON SCHEMA {schema} FROM {role}"),
        ]
    });
    let given = spec.schemas.iter().flat_map(|schema| {
        let schema = quote_ident(schema);
        [
            format!("GRANT USAGE ON SCHEMA {schema} TO {role}"),
            format!("GRANT SELECT ON ALL TABLES IN SCHEMA {schema} TO {role}"),
            // Covers tables the person running this creates later.
            format!("ALTER DEFAULT PRIVILEGES IN SCHEMA {schema} GRANT SELECT ON TABLES TO {role}"),
        ]
    });
    let statements = std::iter::once(login)
        .chain(
            settings
                .into_iter()
                .chain(taken_away)
                .chain(given)
                .map(|run| Statement {
                    run: run.into(),
                    shown: None,
                }),
        )
        .collect();
    AiLoginPlan {
        statements,
        creates: !exists,
    }
}

/// An identifier, always quoted, so any name is safe in the SQL.
pub(crate) fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub(crate) fn quote_literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// A connection made with the AI's own login, checked to be read-only.
#[derive(Debug)]
pub struct AiServer {
    server: Server,
    warnings: Box<[LoginProblem]>,
}

impl AiServer {
    /// Connects as the AI's login, then refuses it if it can do more than
    /// read. Problems that do not block are kept as [`AiServer::warnings`].
    pub async fn connect(options: &ConnectOptions<'_>) -> Result<Self> {
        let server = Server::connect(options).await?;
        let (blocking, warnings): (Vec<_>, Vec<_>) = server
            .ai_login_problems()
            .await?
            .into_iter()
            .partition(LoginProblem::blocks);
        if !blocking.is_empty() {
            return Err(Refused::UnsafeLogin(blocking.into()).into());
        }
        Ok(Self {
            server,
            warnings: warnings.into(),
        })
    }

    #[must_use]
    pub fn warnings(&self) -> &[LoginProblem] {
        &self.warnings
    }

    /// The connection, for reading the catalog: through this login it
    /// lists only what the AI may read.
    #[must_use]
    pub const fn server(&self) -> &Server {
        &self.server
    }

    /// The AI's read-only session over its own login.
    pub fn session(
        &mut self,
        access: sequelizer_engine::AiAccess,
        limits: Limits,
    ) -> std::result::Result<AiSession<'_>, Refused> {
        self.server.ai_session(access, limits)
    }
}

/// A password for the AI's login, from the operating system's secure random
/// source: 32 bytes as 64 hex characters. Store it in the Keychain; it is
/// sent to the server only as a SCRAM verifier.
pub fn new_password() -> Result<Box<str>> {
    let mut bytes = [0_u8; 32];
    rustls::crypto::aws_lc_rs::default_provider()
        .secure_random
        .fill(&mut bytes)
        .map_err(|_| Error::Random)?;
    let text: String = bytes
        .iter()
        .flat_map(|b| [b >> 4, b & 0xf])
        .filter_map(|nibble| char::from_digit(u32::from(nibble), 16))
        .collect();
    Ok(text.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_quoted_so_any_name_is_safe() {
        assert_eq!(quote_ident("sequelizer_ai"), "\"sequelizer_ai\"");
        assert_eq!(
            quote_ident("a\"; DROP ROLE x; --"),
            "\"a\"\"; DROP ROLE x; --\""
        );
        assert_eq!(quote_literal("it's"), "'it''s'");
    }

    #[test]
    fn the_shown_plan_hides_the_password_and_its_verifier() {
        let spec = AiLoginSpec::new(&["public", "billing"]);
        let plan = plan(&spec, "hunter2-hunter2", "orders", false, &[]);
        let shown = plan.shown();
        assert!(plan.creates());
        assert!(shown.starts_with("CREATE ROLE \"sequelizer_ai\" WITH LOGIN NOSUPERUSER"));
        assert!(shown.contains("PASSWORD '…'"));
        assert!(!shown.contains("hunter2"));
        assert!(!shown.contains("SCRAM-SHA-256"));
        assert!(!format!("{plan:?}").contains("SCRAM-SHA-256"));
        assert!(
            shown
                .contains("GRANT SELECT ON ALL TABLES IN SCHEMA \"billing\" TO \"sequelizer_ai\";")
        );
        assert!(
            !shown.contains("INSERT") && !shown.contains("UPDATE") && !shown.contains("DELETE")
        );
    }

    #[test]
    fn schemas_no_longer_chosen_are_taken_away() {
        let spec = AiLoginSpec::new(&["public"]);
        let plan = plan(&spec, "pw", "orders", true, &["public", "billing"]);
        let shown = plan.shown();
        assert!(shown.starts_with("ALTER ROLE"));
        assert!(
            shown.contains(
                "REVOKE SELECT ON ALL TABLES IN SCHEMA \"billing\" FROM \"sequelizer_ai\";"
            )
        );
        assert!(!shown.contains("REVOKE SELECT ON ALL TABLES IN SCHEMA \"public\""));
    }

    #[test]
    fn passwords_are_long_and_differ() {
        let a = new_password().unwrap();
        let b = new_password().unwrap();
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
    }

    #[test]
    fn only_create_in_a_schema_is_a_warning() {
        assert!(!LoginProblem::CreatesIn("public".into()).blocks());
        assert!(LoginProblem::MemberOf("pg_signal_backend".into()).blocks());
        assert!(LoginProblem::Writes { tables: 1 }.blocks());
    }
}
