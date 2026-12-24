//! Admin's Roles and access, for PostgreSQL: roles and memberships
//! (`pg_roles`, `pg_auth_members`), who can read a table's columns and
//! through which role (`has_column_privilege`, the table's and columns'
//! ACLs), row security (`pg_policy`), a new role's SQL, and a count of the
//! rows a role sees, run as that role, read-only and rolled back. Every
//! login may read all of these catalogs; creating a role takes CREATEROLE.

use std::fmt;

use sequelizer_engine::roles::{
    NewRole, PersonalTable, Policy, Reach, Role, Roles, RowSecurity, SecuredTable, Who, WhoLogin,
};
use tokio_postgres::Row;
use tokio_postgres::types::Type;

use crate::quote::{Statement, quote_ident, quote_literal};
use crate::table::unsigned;
use crate::{Error, Result, Server};

/// Where the page's facts come from, said under it.
pub const SOURCES: &str = "pg_roles and pg_auth_members (roles and memberships), \
     has_column_privilege and the table's grants (who can see), pg_policy (row security). \
     Personal columns are the ones commented [pii]. Read when the page opens.";

/// Personal columns: commented `[pii]`, on tables and views people query
/// (a partition's columns are its parent's).
const PII: &str = "pii AS (
     SELECT a.attrelid, a.attnum, n.nspname, c.relname
       FROM pg_catalog.pg_description d
       JOIN pg_catalog.pg_attribute a ON a.attrelid = d.objoid AND a.attnum = d.objsubid
       JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
       JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
      WHERE d.classoid = 'pg_catalog.pg_class'::pg_catalog.regclass AND d.objsubid > 0
        AND NOT a.attisdropped AND d.description ILIKE '%[pii]%'
        AND c.relkind IN ('r', 'p', 'v', 'm', 'f') AND NOT c.relispartition)";

/// Roles people made (built-in `pg_*` ones are counted, not listed), with
/// how many personal columns each may read.
fn roles_query() -> String {
    format!(
        "WITH {PII}
         SELECT r.rolname::text, r.rolcanlogin, r.rolsuper, r.rolcreaterole, r.rolcreatedb,
                r.rolreplication, r.rolbypassrls, r.rolconnlimit,
                pg_catalog.date_part('epoch', r.rolvaliduntil)::float8,
                pg_catalog.shobj_description(r.oid, 'pg_authid'),
                ARRAY(SELECT g.rolname::text FROM pg_catalog.pg_auth_members m
                        JOIN pg_catalog.pg_roles g ON g.oid = m.roleid
                       WHERE m.member = r.oid ORDER BY 1),
                (SELECT pg_catalog.count(*) FROM pg_catalog.pg_auth_members m
                  WHERE m.roleid = r.oid)::int8,
                (SELECT pg_catalog.count(*) FROM pii
                  WHERE pg_catalog.has_column_privilege(r.oid, pii.attrelid, pii.attnum, 'SELECT'))::int8
           FROM pg_catalog.pg_roles r
          WHERE r.rolname !~ '^pg_'
          ORDER BY r.rolcanlogin DESC, r.rolname COLLATE \"C\"
          LIMIT 500"
    )
}

const BUILTIN: &str = "SELECT pg_catalog.count(*)::int8 FROM pg_catalog.pg_roles r
     WHERE r.rolname ~ '^pg_'";

fn personal_tables_query() -> String {
    format!(
        "WITH {PII}
         SELECT pii.nspname::text, pii.relname::text, pg_catalog.count(*)::int8
           FROM pii GROUP BY 1, 2 ORDER BY 3 DESC, 1, 2 LIMIT 12"
    )
}

/// The group roles this login may make a new role a member of: any, for a
/// superuser; before 16, any non-superuser group for CREATEROLE; from 16,
/// those it holds with ADMIN OPTION.
const GRANTABLE: &str = "SELECT g.rolname::text
     FROM pg_catalog.pg_roles g, pg_catalog.pg_roles me
    WHERE me.rolname = current_user AND g.rolname !~ '^pg_' AND NOT g.rolcanlogin
      AND (me.rolsuper
           OR pg_catalog.pg_has_role(current_user, g.oid, 'MEMBER WITH ADMIN OPTION')
           OR (pg_catalog.current_setting('server_version_num')::int < 160000
               AND me.rolcreaterole AND NOT g.rolsuper))
    ORDER BY 1 LIMIT 200";

/// The table, its columns and whether each is personal.
const WHO_COLUMNS: &str = "SELECT a.attname::text,
        COALESCE(pg_catalog.col_description(c.oid, a.attnum) ILIKE '%[pii]%', false),
        c.relrowsecurity
     FROM pg_catalog.pg_class c
     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
     JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
    WHERE n.nspname = $1 AND c.relname = $2 AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
    ORDER BY a.attnum";

/// For every login: which columns it may read, and through what. A
/// superuser needs nothing; an owner (or a member of the owner) owns it;
/// otherwise the roles it uses whose grants name the table or a column,
/// `PUBLIC`, or `pg_read_all_data`.
const WHO_LOGINS: &str = "WITH t AS (
       SELECT c.oid, c.relowner, c.relacl FROM pg_catalog.pg_class c
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = $1 AND c.relname = $2),
     cols AS (
       SELECT a.attnum, a.attacl,
              COALESCE(pg_catalog.col_description(t.oid, a.attnum) ILIKE '%[pii]%', false) AS pii
         FROM t
         JOIN pg_catalog.pg_attribute a ON a.attrelid = t.oid AND a.attnum > 0
          AND NOT a.attisdropped),
     granted AS (
       SELECT x.grantee FROM t CROSS JOIN LATERAL pg_catalog.aclexplode(t.relacl) x
        WHERE x.privilege_type = 'SELECT'
       UNION
       SELECT x.grantee FROM cols CROSS JOIN LATERAL pg_catalog.aclexplode(cols.attacl) x
        WHERE x.privilege_type = 'SELECT'),
     personal AS (
       SELECT x.grantee FROM t CROSS JOIN LATERAL pg_catalog.aclexplode(t.relacl) x
        WHERE x.privilege_type = 'SELECT' AND EXISTS (SELECT FROM cols WHERE cols.pii)
       UNION
       SELECT x.grantee FROM cols CROSS JOIN LATERAL pg_catalog.aclexplode(cols.attacl) x
        WHERE x.privilege_type = 'SELECT' AND cols.pii)
     SELECT r.rolname::text,
            ARRAY(SELECT pg_catalog.has_column_privilege(r.oid, t.oid, cols.attnum, 'SELECT')
                    FROM cols ORDER BY cols.attnum),
            CASE
              WHEN r.rolsuper THEN ARRAY['superuser']
              WHEN pg_catalog.pg_has_role(r.oid, t.relowner, 'USAGE')
                THEN ARRAY['owner ' || pg_catalog.pg_get_userbyid(t.relowner)]
              ELSE ARRAY(
                SELECT CASE WHEN g.grantee = 0 THEN 'PUBLIC'
                            ELSE pg_catalog.pg_get_userbyid(g.grantee) END
                  FROM granted g
                 WHERE g.grantee = 0 OR pg_catalog.pg_has_role(r.oid, g.grantee, 'USAGE')
                 ORDER BY g.grantee <> r.oid, 1)
                || CASE WHEN pg_catalog.pg_has_role(r.oid, 'pg_read_all_data', 'USAGE')
                        THEN ARRAY['pg_read_all_data'] ELSE ARRAY[]::text[] END
            END,
            CASE
              WHEN r.rolsuper THEN ARRAY['superuser']
              WHEN pg_catalog.pg_has_role(r.oid, t.relowner, 'USAGE')
                THEN ARRAY['owner ' || pg_catalog.pg_get_userbyid(t.relowner)]
              ELSE ARRAY(
                SELECT CASE WHEN g.grantee = 0 THEN 'PUBLIC'
                            ELSE pg_catalog.pg_get_userbyid(g.grantee) END
                  FROM personal g
                 WHERE g.grantee = 0 OR pg_catalog.pg_has_role(r.oid, g.grantee, 'USAGE')
                 ORDER BY g.grantee <> r.oid, 1)
                || CASE WHEN pg_catalog.pg_has_role(r.oid, 'pg_read_all_data', 'USAGE')
                        AND EXISTS (SELECT FROM cols WHERE cols.pii)
                        THEN ARRAY['pg_read_all_data'] ELSE ARRAY[]::text[] END
            END
       FROM pg_catalog.pg_roles r, t
      WHERE r.rolcanlogin AND r.rolname !~ '^pg_'
      ORDER BY r.rolname COLLATE \"C\"
      LIMIT 200";

const SECURED: &str = "SELECT n.nspname::text, c.relname::text,
        pg_catalog.pg_get_userbyid(c.relowner)::text, c.relforcerowsecurity, c.reltuples::float8
     FROM pg_catalog.pg_class c
     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    WHERE c.relrowsecurity AND c.relkind IN ('r', 'p')
    ORDER BY 1, 2 LIMIT 100";

const POLICIES: &str = "SELECT n.nspname::text, c.relname::text, p.polname::text,
        p.polcmd::text, p.polpermissive,
        ARRAY(SELECT CASE WHEN r = 0 THEN 'public' ELSE pg_catalog.pg_get_userbyid(r) END
                FROM pg_catalog.unnest(p.polroles) r),
        pg_catalog.pg_get_expr(p.polqual, p.polrelid),
        pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid)
     FROM pg_catalog.pg_policy p
     JOIN pg_catalog.pg_class c ON c.oid = p.polrelid
     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    WHERE c.relrowsecurity
    ORDER BY 1, 2, 3 LIMIT 500";

const BYPASS: &str = "SELECT r.rolname::text FROM pg_catalog.pg_roles r
     WHERE (r.rolsuper OR r.rolbypassrls) AND r.rolname !~ '^pg_' ORDER BY 1";

/// The roles named in policies that this login may become.
const SETTABLE: &str = "SELECT DISTINCT r.rolname::text
     FROM pg_catalog.pg_policy p
     CROSS JOIN LATERAL pg_catalog.unnest(p.polroles) pr
     JOIN pg_catalog.pg_roles r ON r.oid = pr
    WHERE pg_catalog.pg_has_role(current_user, r.oid, 'MEMBER')
    ORDER BY 1";

/// The tables and personal columns a role may read; `public` for a role
/// that is a member of nothing.
fn reach_query() -> String {
    format!(
        "WITH {PII}
         SELECT (SELECT pg_catalog.count(*) FROM pg_catalog.pg_class c
                   JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
                  WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f') AND NOT c.relispartition
                    AND n.nspname <> 'information_schema' AND n.nspname !~ '^pg_'
                    AND pg_catalog.has_table_privilege($1, c.oid, 'SELECT'))::int8,
                (SELECT pg_catalog.count(*) FROM pii
                  WHERE pg_catalog.has_column_privilege($1, pii.attrelid, pii.attnum,
                                                        'SELECT'))::int8"
    )
}

/// The SQL that creates a role, in order.
#[derive(Clone, PartialEq, Eq)]
pub struct RolePlan {
    statements: Box<[Statement]>,
    password: bool,
    login: bool,
    name: Box<str>,
}

impl fmt::Debug for RolePlan {
    /// Never prints the verifier.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RolePlan")
            .field("shown", &self.shown())
            .finish_non_exhaustive()
    }
}

impl RolePlan {
    /// The new role's name, as typed.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The SQL for a person to read, and for the audit log: the password's
    /// verifier replaced by `'…'`.
    #[must_use]
    pub fn shown(&self) -> String {
        let body = self.statements.iter().fold(String::new(), |mut text, s| {
            text.push_str(s.shown.as_deref().unwrap_or(&s.run));
            text.push_str(";\n");
            text
        });
        format!("{body}{}", self.no_password_note())
    }

    /// For a login made without a password, the line that says so: whoever
    /// reads the SQL, on screen or in a ticket, learns it can't sign in yet.
    fn no_password_note(&self) -> String {
        if self.login && !self.password {
            format!(
                "-- no password yet: it can't sign in until one is set \
                 (\\password {} in psql)\n",
                quote_ident(&self.name)
            )
        } else {
            String::new()
        }
    }

    /// The SQL for someone else to run, as one transaction: it carries the
    /// password's SCRAM verifier, which is what the server keeps, never the
    /// password. For a ticket; logs get [`RolePlan::shown`].
    #[must_use]
    pub fn for_ticket(&self) -> String {
        let body = self.statements.iter().fold(String::new(), |mut text, s| {
            text.push_str(&s.run);
            text.push_str(";\n");
            text
        });
        format!("BEGIN;\n{body}COMMIT;\n{}", self.no_password_note())
    }
}

/// The SQL that creates `role`. Names are always quoted; the password goes
/// only as a SCRAM-SHA-256 verifier.
#[must_use]
pub fn plan_role(role: &NewRole) -> RolePlan {
    let name = quote_ident(role.name.trim());
    let password = role
        .password
        .as_deref()
        .filter(|p| role.login && !p.is_empty());
    let attributes = [
        Some(if role.login { "LOGIN" } else { "NOLOGIN" }.to_owned()),
        role.connection_limit
            .map(|n| format!("CONNECTION LIMIT {n}")),
        role.valid_until
            .as_deref()
            .filter(|_| role.login)
            .map(|d| format!("VALID UNTIL {}", quote_literal(d.trim()))),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" ");
    let create = match password {
        Some(password) => {
            let verifier = postgres_protocol::password::scram_sha_256(password.as_bytes());
            Statement {
                run: format!(
                    "CREATE ROLE {name} WITH {attributes} PASSWORD {}",
                    quote_literal(&verifier)
                )
                .into(),
                shown: Some(format!("CREATE ROLE {name} WITH {attributes} PASSWORD '…'").into()),
            }
        }
        None => Statement {
            run: format!("CREATE ROLE {name} WITH {attributes}").into(),
            shown: None,
        },
    };
    let rest = [
        role.member_of
            .as_deref()
            .map(|group| format!("GRANT {} TO {name}", quote_ident(group))),
        role.statement_timeout_s
            .map(|s| format!("ALTER ROLE {name} SET statement_timeout = '{s}s'")),
        role.read_only
            .then(|| format!("ALTER ROLE {name} SET default_transaction_read_only = on")),
    ]
    .into_iter()
    .flatten()
    .map(|run| Statement {
        run: run.into(),
        shown: None,
    });
    RolePlan {
        statements: std::iter::once(create).chain(rest).collect(),
        password: password.is_some(),
        login: role.login,
        name: role.name.trim().into(),
    }
}

/// Who the session acts as, and whose the tables of a name are, if they
/// are all one login's.
const OWNER_OF: &str = "\
    SELECT current_user::text,
      (SELECT min(pg_catalog.pg_get_userbyid(c.relowner)::text)
       FROM pg_catalog.pg_class c
       WHERE c.relname = $1 AND c.relkind IN ('r', 'p', 'v', 'm', 'f', 'S')
       HAVING count(DISTINCT c.relowner) = 1)";

/// Who was refused a table, and who could do it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    /// Who the session acts as: the login, unless it has set a role.
    pub acting: Box<str>,
    /// Whose the table is, when every one of its name has one owner.
    pub owner: Option<Box<str>>,
}

impl Server {
    /// Whose the table (or view, or sequence) named `name` is, and who this
    /// session acts as.
    pub async fn owner_of(&self, name: &str) -> Result<Owner> {
        self.guarded(async {
            let row = self
                .client
                .query_typed(OWNER_OF, &[(&name, Type::NAME)])
                .await?;
            let row = row
                .first()
                .ok_or_else(|| Error::Unexpected("no answer to who owns it".into()))?;
            Ok(Owner {
                acting: row.try_get(0)?,
                owner: row.try_get(1)?,
            })
        })
        .await
    }

    /// Every role people made, the built-in ones counted, the tables with
    /// personal columns and what this login may grant.
    pub async fn roles(&self) -> Result<Roles> {
        let roles_sql = roles_query();
        let personal_sql = personal_tables_query();
        self.guarded(async {
            let (roles, builtin, personal, grantable) = tokio::try_join!(
                self.client.query(roles_sql.as_str(), &[]),
                self.client.query_one(BUILTIN, &[]),
                self.client.query(personal_sql.as_str(), &[]),
                self.client.query(GRANTABLE, &[]),
            )?;
            Ok(Roles {
                roles: roles.iter().map(read_role).collect::<Result<_>>()?,
                builtin: count32(builtin.try_get(0)?),
                personal_tables: personal
                    .iter()
                    .map(|row| {
                        Ok(PersonalTable {
                            schema: row.try_get::<_, &str>(0)?.into(),
                            table: row.try_get::<_, &str>(1)?.into(),
                            columns: count32(row.try_get(2)?),
                        })
                    })
                    .collect::<Result<_>>()?,
                grantable: names(&grantable)?,
            })
        })
        .await
    }

    /// Who can read `schema.table`, column by column. `None` if there is
    /// no such table.
    pub async fn who_can_see(&self, schema: &str, table: &str) -> Result<Option<Who>> {
        let args: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 2] =
            [(&schema, Type::TEXT), (&table, Type::TEXT)];
        self.guarded(async {
            let (columns, logins) = tokio::try_join!(
                self.client.query_typed(WHO_COLUMNS, &args),
                self.client.query_typed(WHO_LOGINS, &args),
            )?;
            let Some(first) = columns.first() else {
                return Ok(None);
            };
            let row_security: bool = first.try_get(2)?;
            let columns = columns
                .iter()
                .map(|row| Ok((row.try_get::<_, &str>(0)?.into(), row.try_get(1)?)))
                .collect::<Result<Vec<(Box<str>, bool)>>>()?;
            let mut logins = logins
                .iter()
                .map(|row| {
                    let via: Vec<&str> = row.try_get(2)?;
                    let personal_via: Vec<&str> = row.try_get(3)?;
                    Ok(WhoLogin {
                        login: row.try_get::<_, &str>(0)?.into(),
                        can: row.try_get(1)?,
                        via: via.into_iter().map(Into::into).collect(),
                        personal_via: personal_via.into_iter().map(Into::into).collect(),
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            // Those that read something first, most columns first.
            logins.sort_by_key(|w| std::cmp::Reverse(w.can.iter().filter(|c| **c).count()));
            Ok(Some(Who {
                schema: schema.into(),
                table: table.into(),
                columns,
                logins,
                row_security,
            }))
        })
        .await
    }

    /// The tables with row security on, their policies, who bypasses them,
    /// and which policy roles this login may count rows as.
    pub async fn row_security(&self) -> Result<RowSecurity> {
        self.guarded(async {
            let (tables, policies, bypass, settable) = tokio::try_join!(
                self.client.query(SECURED, &[]),
                self.client.query(POLICIES, &[]),
                self.client.query(BYPASS, &[]),
                self.client.query(SETTABLE, &[]),
            )?;
            let mut tables = tables
                .iter()
                .map(|row| {
                    Ok(SecuredTable {
                        schema: row.try_get::<_, &str>(0)?.into(),
                        table: row.try_get::<_, &str>(1)?.into(),
                        owner: row.try_get::<_, &str>(2)?.into(),
                        forced: row.try_get(3)?,
                        rows: estimate(row.try_get(4)?),
                        policies: Vec::new(),
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            for row in &policies {
                let (schema, table): (&str, &str) = (row.try_get(0)?, row.try_get(1)?);
                if let Some(t) = tables
                    .iter_mut()
                    .find(|t| &*t.schema == schema && &*t.table == table)
                {
                    t.policies.push(read_policy(row)?);
                }
            }
            Ok(RowSecurity {
                tables,
                bypass: names(&bypass)?,
                settable: names(&settable)?,
            })
        })
        .await
    }

    /// The tables and personal columns `role` may read (`None`: what every
    /// role may, through `PUBLIC`).
    pub async fn reach(&self, role: Option<&str>) -> Result<Reach> {
        let role = role.unwrap_or("public");
        let sql = reach_query();
        let row = self
            .guarded(async {
                Ok(self
                    .client
                    .query_typed_one(&sql, &[(&role, Type::TEXT)])
                    .await?)
            })
            .await?;
        Ok(Reach {
            tables: unsigned(row.try_get(0)?).unwrap_or(0),
            personal: unsigned(row.try_get(1)?).unwrap_or(0),
        })
    }

    /// Creates a role: an Admin action, once confirmed. One transaction,
    /// so a grant that fails leaves no half-made role.
    pub async fn create_role(&mut self, plan: &RolePlan) -> Result<()> {
        let tx = self.client.transaction().await?;
        for statement in &plan.statements {
            tx.batch_execute(&statement.run).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// How many rows of `schema.table` `role` sees, counted as that role in
    /// a read-only transaction that is rolled back, within ten seconds.
    pub async fn count_as(&mut self, role: &str, schema: &str, table: &str) -> Result<u64> {
        let tx = self.client.transaction().await?;
        tx.batch_execute(&format!(
            "SET TRANSACTION READ ONLY; SET LOCAL statement_timeout = '10s'; \
             SET LOCAL lock_timeout = '2s'; SET LOCAL ROLE {}",
            quote_ident(role)
        ))
        .await?;
        let row = tx
            .query_one(
                &format!(
                    "SELECT pg_catalog.count(*) FROM {}.{}",
                    quote_ident(schema),
                    quote_ident(table)
                ),
                &[],
            )
            .await?;
        let n: i64 = row.try_get(0)?;
        tx.rollback().await?;
        u64::try_from(n).map_err(|_| Error::Unexpected(format!("a count of {n}").into()))
    }
}

fn read_role(row: &Row) -> Result<Role> {
    let member_of: Vec<&str> = row.try_get(10)?;
    let limit: i32 = row.try_get(7)?;
    Ok(Role {
        name: row.try_get::<_, &str>(0)?.into(),
        login: row.try_get(1)?,
        superuser: row.try_get(2)?,
        create_role: row.try_get(3)?,
        create_db: row.try_get(4)?,
        replication: row.try_get(5)?,
        bypass_rls: row.try_get(6)?,
        connection_limit: u32::try_from(limit).ok(),
        valid_until: row
            .try_get::<_, Option<f64>>(8)?
            .filter(|t| t.is_finite())
            .map(epoch),
        comment: row.try_get::<_, Option<&str>>(9)?.map(Into::into),
        member_of: member_of.into_iter().map(Into::into).collect(),
        members: count32(row.try_get(11)?),
        personal: count32(row.try_get(12)?),
    })
}

fn read_policy(row: &Row) -> Result<Policy> {
    let command = match row.try_get::<_, &str>(3)? {
        "r" => "SELECT",
        "a" => "INSERT",
        "w" => "UPDATE",
        "d" => "DELETE",
        _ => "ALL",
    };
    let roles: Vec<&str> = row.try_get(5)?;
    Ok(Policy {
        name: row.try_get::<_, &str>(2)?.into(),
        command: command.into(),
        permissive: row.try_get(4)?,
        roles: roles.into_iter().map(Into::into).collect(),
        using: row.try_get::<_, Option<&str>>(6)?.map(Into::into),
        check: row.try_get::<_, Option<&str>>(7)?.map(Into::into),
    })
}

fn names(rows: &[Row]) -> Result<Vec<Box<str>>> {
    rows.iter()
        .map(|row| Ok(row.try_get::<_, &str>(0)?.into()))
        .collect()
}

fn count32(n: i64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "seconds since 1970, finite, well inside i64"
)]
fn epoch(seconds: f64) -> i64 {
    seconds as i64
}

/// The planner's row estimate; none before the first ANALYZE (-1 from 14).
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a non-negative finite estimate, shown rounded"
)]
fn estimate(rows: f64) -> Option<u64> {
    (rows.is_finite() && rows >= 0.0).then_some(rows as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_role_is_quoted_and_its_password_never_shown() {
        let plan = plan_role(&NewRole {
            name: "maria \"m\"".into(),
            login: true,
            password: Some("s3cret".into()),
            valid_until: Some("2027-03-08".into()),
            member_of: Some("readonly_base".into()),
            connection_limit: Some(5),
            statement_timeout_s: Some(60),
            read_only: true,
        });
        let shown = plan.shown();
        assert_eq!(
            shown,
            "CREATE ROLE \"maria \"\"m\"\"\" WITH LOGIN CONNECTION LIMIT 5 VALID UNTIL '2027-03-08' PASSWORD '…';\n\
             GRANT \"readonly_base\" TO \"maria \"\"m\"\"\";\n\
             ALTER ROLE \"maria \"\"m\"\"\" SET statement_timeout = '60s';\n\
             ALTER ROLE \"maria \"\"m\"\"\" SET default_transaction_read_only = on;\n"
        );
        let ticket = plan.for_ticket();
        assert!(ticket.starts_with("BEGIN;\n") && ticket.ends_with("COMMIT;\n"));
        assert!(ticket.contains("PASSWORD 'SCRAM-SHA-256$"));
        assert!(!ticket.contains("s3cret") && !format!("{plan:?}").contains("SCRAM"));
    }

    #[test]
    fn a_login_without_a_password_says_how_it_gets_one() {
        let plan = plan_role(&NewRole {
            name: "bob".into(),
            login: true,
            ..NewRole::default()
        });
        assert_eq!(
            plan.shown(),
            "CREATE ROLE \"bob\" WITH LOGIN;\n-- no password yet: it can't sign in until one is \
             set (\\password \"bob\" in psql)\n"
        );
        // The ticket says it too: a DBA running it would otherwise make a
        // login nobody can use, without knowing.
        assert!(
            plan.for_ticket()
                .ends_with("COMMIT;\n-- no password yet: it can't sign in until one is set (\\password \"bob\" in psql)\n"),
            "{}",
            plan.for_ticket()
        );
        let group = plan_role(&NewRole {
            name: "readers".into(),
            password: Some("ignored".into()),
            valid_until: Some("2027-01-01".into()),
            ..NewRole::default()
        });
        assert_eq!(group.shown(), "CREATE ROLE \"readers\" WITH NOLOGIN;\n");
    }
}
