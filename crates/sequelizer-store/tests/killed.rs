//! The app killed as it writes: everything the store said it kept is there
//! when it is opened again, and the file is sound.

use std::io::{BufRead as _, BufReader};
use std::process::{Command, Stdio};

use sequelizer_store::{Actor, Ran, Scope, Store};

const SCOPE: Scope<'static> = Scope {
    connection: "c",
    database: "d",
};
/// Set for the copy of this test that writes until it is killed.
const WRITES_TO: &str = "SEQUELIZER_TEST_KILLED";

#[test]
fn what_was_kept_survives_a_kill() {
    if let Ok(path) = std::env::var(WRITES_TO) {
        write_on(&path).unwrap();
        return;
    }
    let folder = std::env::temp_dir().join(format!("sqz-killed-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("s.db");
    let mut kept = 0_usize;
    for lines in [1, 7, 40, 90] {
        let mut writer = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "what_was_kept_survives_a_kill", "--nocapture"])
            .env(WRITES_TO, &path)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let said = BufReader::new(writer.stdout.take().unwrap()).lines();
        let mut said = said
            .map(Result::unwrap)
            .filter(|line| line.contains("kept "));
        assert_eq!(said.by_ref().take(lines).count(), lines);
        writer.kill().unwrap();
        writer.wait().unwrap();
        // What it said before it was gone, and hadn't been read.
        kept += lines + said.count();

        let store = Store::open(&path).unwrap();
        let found = store.history(SCOPE, None, 10_000).unwrap().len();
        // One more may have been kept, and never said.
        assert!(found == kept || found == kept + 1, "{found} of {kept}");
        kept = found;
        drop(store);
        let db = rusqlite::Connection::open(&path).unwrap();
        let sound: String = db
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(sound, "ok");
    }
    std::fs::remove_dir_all(folder).unwrap();
}

/// Writes until it is killed, or can't.
fn write_on(path: &str) -> sequelizer_store::Result<()> {
    use std::io::Write as _;

    let store = Store::open(path.as_ref())?;
    let ran = Ran {
        scope: SCOPE,
        sql: "SELECT 1",
        actor: Actor::Person,
        duration_ms: 1,
        rows: Some(1),
        error: None,
    };
    loop {
        let id = store.record(&ran)?;
        if writeln!(std::io::stdout(), "kept {id}").is_err() {
            return Ok(());
        }
    }
}
