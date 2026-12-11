//! Server settings, for Admin: every setting with its value, its built-in
//! default and when a change takes effect (`pg_settings`); the few worth
//! a look, each with the reason read from this server; and changing one
//! (`ALTER SYSTEM`, then `pg_reload_conf()`), which the server allows a
//! superuser and, from 15, a login granted that setting.

use sequelizer_engine::Version;
use sequelizer_engine::admin::{Effect, Setting};
use tokio_postgres::Row;

use crate::ddl::name;
use crate::table::unsigned;
use crate::upkeep::{bytes, grouped};
use crate::{Result, Server};

/// Where the page's facts come from, said under it.
pub const SOURCES: &str = "pg_settings (value, built-in default, when a change takes effect), \
     pg_stat_activity and pg_stat_database (what makes a setting worth a look). Read when the \
     page opens.";

/// Every setting the login may see. `{may}` is the version's test of
/// whether it may change one.
const SETTINGS: &str = "SELECT s.name, s.setting, s.unit, s.boot_val, s.context, s.source,
        s.pending_restart, s.short_desc, s.vartype, {may}
     FROM pg_catalog.pg_settings s ORDER BY s.name";
const MAY: &str = "(SELECT r.rolsuper FROM pg_catalog.pg_roles r WHERE r.rolname = current_user)";
const MAY_15: &str = "(SELECT r.rolsuper FROM pg_catalog.pg_roles r WHERE r.rolname = current_user)
        OR pg_catalog.has_parameter_privilege(s.name, 'ALTER SYSTEM')";

/// What decides whether a setting is worth a look: sessions in use, and
/// temporary files written on this database since its statistics were
/// reset.
const LOAD: &str = "SELECT (SELECT pg_catalog.count(*) FROM pg_catalog.pg_stat_activity
                WHERE backend_type = 'client backend')::int8,
        d.temp_bytes, pg_catalog.to_char(d.stats_reset, 'DD Mon YYYY')
     FROM pg_catalog.pg_stat_database d WHERE d.datname = pg_catalog.current_database()";

/// The server's load, for the reasons.
#[derive(Debug, Clone, Copy, Default)]
struct Load<'a> {
    sessions: u64,
    temp: u64,
    since: Option<&'a str>,
}

/// The statements that set `setting` to `value` (or back to its default,
/// with `None`) and reload the configuration, as the person is shown them.
#[must_use]
pub fn setting_sql(setting: &str, value: Option<&str>) -> String {
    let named = setting_name(setting);
    match value {
        Some(value) => format!(
            "ALTER SYSTEM SET {named} = '{}';\nSELECT pg_reload_conf();",
            value.replace('\'', "''")
        ),
        None => format!("ALTER SYSTEM RESET {named};\nSELECT pg_reload_conf();"),
    }
}

/// A setting's name as SQL: each dotted part on its own
/// (`pg_stat_statements.max`).
fn setting_name(setting: &str) -> String {
    setting.split('.').map(name).collect::<Vec<_>>().join(".")
}

impl Server {
    /// Every setting this login may see, the ones worth a look with why.
    /// One round trip.
    pub async fn settings(&self) -> Result<Vec<Setting>> {
        let sql = SETTINGS.replace(
            "{may}",
            if self.version() >= Version::new(15, 0) {
                MAY_15
            } else {
                MAY
            },
        );
        let (rows, load) = self
            .guarded(async {
                Ok(tokio::try_join!(
                    self.client.query_typed(&sql, &[]),
                    self.client.query_typed(LOAD, &[]),
                )?)
            })
            .await?;
        let since: Option<String> = load.first().map(|r| r.try_get(2)).transpose()?.flatten();
        let load = match load.first() {
            Some(row) => Load {
                sessions: unsigned(row.try_get(0)?).unwrap_or(0),
                temp: unsigned(row.try_get(1)?).unwrap_or(0),
                since: since.as_deref(),
            },
            None => Load::default(),
        };
        let max = rows
            .iter()
            .find(|r| {
                r.try_get::<_, &str>(0)
                    .is_ok_and(|n| n == "max_connections")
            })
            .and_then(|r| r.try_get::<_, &str>(1).ok())
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        rows.iter().map(|row| setting(row, load, max)).collect()
    }

    /// Changes `setting` for the whole server (`None`: back to its
    /// default) and reloads the configuration. Two statements: `ALTER
    /// SYSTEM` refuses to run inside a transaction, as one string would.
    pub async fn change_setting(&self, setting: &str, value: Option<&str>) -> Result<()> {
        let named = setting_name(setting);
        let change = match value {
            Some(value) => format!("ALTER SYSTEM SET {named} = '{}'", value.replace('\'', "''")),
            None => format!("ALTER SYSTEM RESET {named}"),
        };
        self.client.batch_execute(&change).await?;
        self.client
            .batch_execute("SELECT pg_catalog.pg_reload_conf()")
            .await?;
        Ok(())
    }
}

fn setting(row: &Row, load: Load<'_>, max_connections: u64) -> Result<Setting> {
    let name: String = row.try_get(0)?;
    let raw: Option<String> = row.try_get(1)?;
    let unit: Option<String> = row.try_get(2)?;
    let boot: Option<String> = row.try_get(3)?;
    let context: String = row.try_get(4)?;
    let source: Option<String> = row.try_get(5)?;
    let raw = raw.unwrap_or_default();
    let value = shown(&raw, unit.as_deref());
    let (why, suggest) = worth(&name, &raw, &value, load, max_connections).unzip();
    Ok(Setting {
        default: boot
            .as_deref()
            .map_or_else(String::new, |b| shown(b, unit.as_deref()))
            .into(),
        effect: match context.as_str() {
            "internal" => Effect::Fixed,
            "postmaster" => Effect::Restart,
            "backend" | "superuser-backend" => Effect::NewSessions,
            _ => Effect::Reload,
        },
        changed: differs(source.as_deref(), &raw, boot.as_deref()),
        pending: row.try_get::<_, Option<bool>>(6)?.unwrap_or(false),
        description: row
            .try_get::<_, Option<String>>(7)?
            .unwrap_or_default()
            .into(),
        why: why.map(Into::into),
        suggest: suggest.flatten().map(Into::into),
        may: row.try_get::<_, Option<bool>>(9)?.unwrap_or(false),
        value: value.into(),
        name: name.into(),
    })
}

/// Whether a setting differs from its built-in default: set somewhere
/// (the file, `ALTER SYSTEM`, the command line) to another value. A file
/// that sets the default again (`shared_buffers = 128MB`, as `initdb`
/// writes it) has changed nothing.
fn differs(source: Option<&str>, raw: &str, boot: Option<&str>) -> bool {
    !matches!(source, Some("default" | "override") | None) && boot != Some(raw)
}

/// A value the way the server writes it in its configuration: `128MB`,
/// `5min`, `on`. Numbers carry their unit, in the largest one that
/// divides them exactly.
fn shown(raw: &str, unit: Option<&str>) -> String {
    let Some(unit) = unit else {
        return if raw.is_empty() {
            "''".to_owned()
        } else {
            raw.to_owned()
        };
    };
    let Ok(n) = raw.parse::<i64>() else {
        return format!("{raw}{unit}");
    };
    if n <= 0 {
        return raw.to_owned();
    }
    let (base, scale): (&[(&str, i64)], i64) = match unit {
        "B" => (MEMORY, 1),
        "kB" => (MEMORY, 1024),
        "8kB" => (MEMORY, 8192),
        "MB" => (MEMORY, 1 << 20),
        "16MB" => (MEMORY, 16 << 20),
        "ms" => (TIME, 1),
        "s" => (TIME, 1000),
        "min" => (TIME, 60_000),
        _ => return format!("{raw}{unit}"),
    };
    let Some(total) = n.checked_mul(scale) else {
        return format!("{raw}{unit}");
    };
    base.iter().find(|(_, size)| total % size == 0).map_or_else(
        || format!("{raw}{unit}"),
        |(label, size)| format!("{}{label}", total / size),
    )
}

const MEMORY: &[(&str, i64)] = &[
    ("TB", 1 << 40),
    ("GB", 1 << 30),
    ("MB", 1 << 20),
    ("kB", 1 << 10),
    ("B", 1),
];
const TIME: &[(&str, i64)] = &[
    ("d", 86_400_000),
    ("h", 3_600_000),
    ("min", 60_000),
    ("s", 1000),
    ("ms", 1),
];

/// Why a setting is worth a look on this server, and a common value to
/// change it to, if there is one.
fn worth(
    name: &str,
    raw: &str,
    value: &str,
    load: Load<'_>,
    max_connections: u64,
) -> Option<(String, Option<&'static str>)> {
    match (name, raw) {
        ("idle_in_transaction_session_timeout", "0") => Some((
            "Off: a transaction left open holds its locks until its session ends. 5 min is a \
             common choice."
                .to_owned(),
            Some("5min"),
        )),
        ("statement_timeout", "0") => Some((
            "Off for everyone. Better set per login (ALTER ROLE … SET statement_timeout = \
             '30s') than for the whole server."
                .to_owned(),
            None,
        )),
        ("random_page_cost", "4") => Some((
            "The default assumes spinning disks. On SSDs 1.1 is usual; check plans after \
             changing it."
                .to_owned(),
            Some("1.1"),
        )),
        ("shared_buffers", "16384") => Some((
            "Still the default, sized for a small machine. About a quarter of the server's \
             memory is usual; it takes a restart."
                .to_owned(),
            None,
        )),
        ("autovacuum", "off") => Some((
            "Off: dead rows pile up, and freezing waits for an emergency vacuum.".to_owned(),
            Some("on"),
        )),
        ("log_min_duration_statement", "-1") => Some((
            "Slow statements aren't logged. 1 s or so is a common choice.".to_owned(),
            Some("1s"),
        )),
        ("work_mem", _) if load.temp > 1 << 30 => Some((
            format!(
                "{} of temporary files on this database{}: some sorts and hashes spill to \
                 disk. Raising it per login is safer than for everyone, since each sort may \
                 use {value}.",
                bytes(load.temp),
                load.since
                    .map_or_else(String::new, |since| format!(" since {since}"))
            ),
            None,
        )),
        ("max_connections", _)
            if max_connections > 0 && load.sessions * 10 >= max_connections * 8 =>
        {
            Some((
                format!(
                    "{} of {} in use. A connection pooler lets many clients share fewer \
                     sessions; raising it takes a restart and memory.",
                    grouped(load.sessions),
                    grouped(max_connections)
                ),
                None,
            ))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_sets_the_default_again_changes_nothing() {
        assert!(!differs(Some("configuration file"), "16384", Some("16384")));
        assert!(differs(Some("configuration file"), "32768", Some("16384")));
        assert!(differs(Some("command line"), "200", Some("100")));
        assert!(!differs(Some("default"), "0", Some("0")));
        assert!(!differs(Some("override"), "C", Some("C.UTF-8")));
    }

    #[test]
    fn values_are_written_the_way_the_server_writes_them() {
        assert_eq!(shown("16384", Some("8kB")), "128MB");
        assert_eq!(shown("4096", Some("kB")), "4MB");
        assert_eq!(shown("300000", Some("ms")), "5min");
        assert_eq!(shown("0", Some("ms")), "0");
        assert_eq!(shown("-1", Some("ms")), "-1");
        assert_eq!(shown("1500", Some("ms")), "1500ms");
        assert_eq!(shown("60", Some("s")), "1min");
        assert_eq!(shown("on", None), "on");
        assert_eq!(shown("", None), "''");
    }

    #[test]
    fn a_change_is_shown_as_the_statements_it_runs() {
        assert_eq!(
            setting_sql("idle_in_transaction_session_timeout", Some("5min")),
            "ALTER SYSTEM SET idle_in_transaction_session_timeout = '5min';\nSELECT \
             pg_reload_conf();"
        );
        assert_eq!(
            setting_sql("pg_stat_statements.max", None),
            "ALTER SYSTEM RESET pg_stat_statements.max;\nSELECT pg_reload_conf();"
        );
        assert_eq!(
            setting_sql("search_path", Some("\"$user\", public; it's")),
            "ALTER SYSTEM SET search_path = '\"$user\", public; it''s';\nSELECT pg_reload_conf();"
        );
    }

    #[test]
    fn only_settings_that_matter_here_are_worth_a_look() {
        let calm = Load::default();
        assert!(worth("idle_in_transaction_session_timeout", "0", "0", calm, 100).is_some());
        assert!(
            worth(
                "idle_in_transaction_session_timeout",
                "300000",
                "5min",
                calm,
                100
            )
            .is_none()
        );
        assert!(worth("work_mem", "4096", "4MB", calm, 100).is_none());
        let busy = Load {
            sessions: 85,
            temp: 41 << 30,
            since: Some("01 Dec 2026"),
        };
        let (why, _) = worth("work_mem", "4096", "4MB", busy, 100).unwrap();
        assert!(why.starts_with("41 GB of temporary files on this database since 01 Dec 2026"));
        let (why, _) = worth("max_connections", "100", "100", busy, 100).unwrap();
        assert!(why.starts_with("85 of 100 in use."));
    }
}
