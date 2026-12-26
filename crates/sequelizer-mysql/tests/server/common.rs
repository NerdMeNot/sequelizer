//! A database of its own on a server of `scripts/test-mysql.sh`, dropped
//! after.

use std::sync::atomic::{AtomicU32, Ordering};

use sequelizer_mysql::{ConnectOptions, MySql, Ran};
use sequelizer_net::tls::Tls;
use tokio::runtime::Runtime;

pub fn port() -> u16 {
    std::env::var("SEQUELIZER_MYSQL_PORT")
        .ok()
        .and_then(|port| port.parse().ok())
        .unwrap_or(5584)
}

pub struct Shop {
    pub server: MySql,
    pub name: String,
    /// Runs the connections.
    pub io: Runtime,
}

pub fn options(database: &str) -> ConnectOptions<'_> {
    ConnectOptions {
        port: port(),
        password: Some("sqz"),
        tls: Tls::Off,
        ..ConnectOptions::new("127.0.0.1", "root", database)
    }
}

pub fn connected(io: &Runtime, options: &ConnectOptions<'_>) -> sequelizer_mysql::Result<MySql> {
    MySql::connect(io.handle(), options, &mut |_| ())
}

impl Shop {
    /// With what `made` makes in it.
    pub fn with(made: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "sqz_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let io = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let first = MySql::connect(
            io.handle(),
            &ConnectOptions {
                tls: Tls::Require,
                ..options("mysql")
            },
            &mut |_| (),
        )
        .unwrap();
        first.run(&format!("CREATE DATABASE {name}")).unwrap();
        drop(first);
        let server = connected(&io, &options(&name)).unwrap();
        let shop = Self { server, name, io };
        for sql in sequelizer_sql::statements(sequelizer_sql::Dialect::MySql, made) {
            shop.run(&made[sql]);
        }
        shop
    }

    pub fn run(&self, sql: &str) -> Option<u64> {
        match self
            .server
            .run(sql)
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
        {
            Ran::Done { rows } => rows,
            Ran::Rows(_) => None,
        }
    }

    /// Rows read as the person, up to 100.
    pub fn rows(&self, sql: &str) -> Vec<Vec<Option<String>>> {
        use sequelizer_engine::result::Cell;
        let Ran::Rows(mut rows) = self
            .server
            .run(sql)
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
        else {
            panic!("no rows: {sql}");
        };
        let page = rows.fetch(0, 100).unwrap();
        (0..page.rows())
            .map(|row| {
                (0..page.columns())
                    .map(|column| match page.cell(row, column).unwrap() {
                        Cell::Null => None,
                        Cell::Text { text, .. } => Some(text.to_owned()),
                    })
                    .collect()
            })
            .collect()
    }
}

impl Drop for Shop {
    fn drop(&mut self) {
        // What is left behind goes with the server.
        self.server.run("ROLLBACK").ok();
        self.server
            .run(&format!("DROP DATABASE {}", self.name))
            .ok();
    }
}
