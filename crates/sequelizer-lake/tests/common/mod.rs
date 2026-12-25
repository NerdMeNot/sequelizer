//! A small lake on local files, made fresh for each test.
#![expect(
    clippy::unwrap_used,
    reason = "a test helper that fails is a failed test"
)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use sequelizer_lake::{Address, Catalog, Lake, Opening, Storage};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// A folder of its own, removed when the test ends.
pub struct Folder(PathBuf);

impl Folder {
    pub fn new() -> Self {
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("sqz-lake-{}-{next}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn catalog(&self) -> String {
        self.0.join("shop.ducklake").to_string_lossy().into_owned()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        // The test is over; a folder left behind is in the temporary one.
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// `sales.orders` (10,000 rows by status), `sales.customers`, a view, and
/// a snapshot for each.
pub fn shop() -> Folder {
    let folder = Folder::new();
    let duck = duckdb::Connection::open_in_memory().unwrap();
    duck.execute_batch(&format!(
        "ATTACH 'ducklake:{}' AS shop (DATA_PATH '{}/files/');
         USE shop;
         CREATE SCHEMA sales;
         CREATE TABLE sales.customers (id INTEGER NOT NULL, name VARCHAR, email VARCHAR);
         INSERT INTO sales.customers SELECT i, 'Customer ' || i, 'c' || i || '@example.com'
           FROM range(100) t(i);
         CREATE TABLE sales.orders (id BIGINT, customer_id INTEGER, status VARCHAR,
           total DECIMAL(10,2), placed_at TIMESTAMP, tags VARCHAR[]);
         INSERT INTO sales.orders SELECT i, i % 100,
           CASE i % 4 WHEN 0 THEN 'paid' WHEN 1 THEN 'sent' WHEN 2 THEN 'refunded' END,
           (i % 1000) / 10, TIMESTAMP '2025-01-01' + INTERVAL (i) MINUTE, ['a', 'b']
           FROM range(10000) t(i);
         COMMENT ON TABLE sales.orders IS 'One row per order';
         COMMENT ON COLUMN sales.orders.total IS 'In euros';
         CREATE VIEW sales.paid AS SELECT * FROM sales.orders WHERE status = 'paid';",
        folder.catalog(),
        folder.path().display(),
    ))
    .unwrap();
    folder
}

pub fn open(folder: &Folder) -> Lake {
    let path = folder.catalog();
    Lake::open(
        &Address {
            catalog: Catalog::DuckDb { path: &path },
            storage: Storage::Plain,
        },
        Opening::default(),
    )
    .unwrap()
}
