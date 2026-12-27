//! Help › Report a Problem and Check for Updates. Both only open a page in
//! the browser: the app itself asks nothing of the network, and a report is
//! the person's to read, change and send. What it starts with names the
//! version, the Mac's, and where in the code the app last crashed, and
//! never a statement, a host or a row.

use std::fmt::Write as _;
use std::path::PathBuf;

use gpui::{App, AppContext as _};

const REPOSITORY: &str = "https://github.com/NerdMeNot/sequelizer";

fn crash_file() -> Option<PathBuf> {
    Some(crate::local::default_path()?.with_file_name("last-crash.txt"))
}

/// From now on a crash leaves a note of where in the code it was. Not of
/// what was said there: that may repeat what was being worked on.
pub fn note_crashes() {
    let said = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        said(info);
        if let (Some(path), Some(at)) = (crash_file(), info.location()) {
            // Nobody is left to tell where it can't be written.
            std::fs::write(path, noted(at.file(), at.line())).ok();
        }
    }));
}

fn noted(file: &str, line: u32) -> String {
    // A dependency's path starts in someone's home folder.
    let from = file.find("crates/").or_else(|| file.find("vendor/"));
    let file = from
        .and_then(|at| file.get(at..))
        .unwrap_or_else(|| file.rsplit('/').next().unwrap_or("somewhere"));
    format!("{file}:{line} (Sequelizer {})\n", env!("CARGO_PKG_VERSION"))
}

/// Opens a new report in the browser, started for the person.
pub fn report(cx: &App) {
    let known = cx.background_spawn(async {
        let crash = crash_file().and_then(|path| std::fs::read_to_string(path).ok());
        let system = std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist");
        (
            system
                .ok()
                .as_deref()
                .and_then(version_in)
                .map(str::to_owned),
            crash,
        )
    });
    cx.spawn(async move |cx| {
        let (system, crash) = known.await;
        let body = body(system.as_deref(), crash.as_deref());
        let url = format!("{REPOSITORY}/issues/new?body={}", escaped(&body));
        cx.update(|cx| cx.open_url(&url));
    })
    .detach();
}

/// Opens the page the releases are on.
pub fn updates(cx: &App) {
    cx.open_url(&format!("{REPOSITORY}/releases"));
}

fn version_in(plist: &str) -> Option<&str> {
    let (_, after) = plist.split_once("<key>ProductVersion</key>")?;
    let (_, value) = after.split_once("<string>")?;
    value.split_once("</string>").map(|(version, _)| version)
}

fn body(system: Option<&str>, crash: Option<&str>) -> String {
    let crash = crash.map_or_else(String::new, |at| format!("\nLast crash: {}", at.trim()));
    format!(
        "This page is public: leave out passwords, hosts, and anything from your databases.\n\n\
         **What I did**\n\n\n**What happened**\n\n\n**What I expected**\n\n\n---\n\
         Sequelizer {}, macOS {}, {}{crash}\n",
        env!("CARGO_PKG_VERSION"),
        system.unwrap_or("?"),
        std::env::consts::ARCH,
    )
}

/// `text` as a part of an address.
fn escaped(text: &str) -> String {
    text.bytes()
        .fold(String::with_capacity(text.len()), |mut out, byte| {
            if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
                out.push(char::from(byte));
            } else {
                // Writing to a String can't fail.
                write!(out, "%{byte:02X}").ok();
            }
            out
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_says_the_versions_and_where_it_crashed_and_no_more() {
        let plist = "<key>ProductVersion</key>\n\t<string>26.1</string>";
        let crash = noted("/Users/someone/code/crates/sequelizer/src/a.rs", 7);
        let body = body(version_in(plist), Some(&crash));
        assert!(body.contains("macOS 26.1"), "{body}");
        assert!(
            body.contains("Last crash: crates/sequelizer/src/a.rs:7"),
            "{body}"
        );
        assert!(!body.contains("someone"));
        assert!(noted("/Users/someone/.cargo/registry/x/lib.rs", 1).starts_with("lib.rs:1"));
        assert_eq!(escaped("a b\n&é"), "a%20b%0A%26%C3%A9");
    }
}
