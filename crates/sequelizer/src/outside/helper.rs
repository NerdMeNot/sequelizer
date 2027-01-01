//! `sequelizer mcp`: the small program another AI app starts and talks to,
//! a line at a time. It opens no window, no database, nor Sequelizer's own
//! file, and is told no password: a question goes to the open app and its
//! answer comes back. It ends when the other app closes its line.
//!
//! One thread does everything; the others only wait, each on one thing (the
//! other app's next line, or one answer), and tell it.

use std::collections::HashMap;
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};

use sequelizer_mcp::{Call, Heard, Said, Session, wire};

/// Said where nothing answers: closed, or turned off. Which can't be told.
const CLOSED: &str = "Sequelizer isn’t open on this Mac, or it isn’t letting other AI apps ask. \
                      Ask the person to open it and look in Settings › General › Other AI apps.";

enum Event {
    /// A line from the other app.
    Line(String),
    /// What came of a call.
    Done(Call, Said),
    /// The other app closed its line.
    End,
}

/// Runs until the other app is done.
pub fn run() -> io::Result<()> {
    let (events, heard) = channel();
    let lines = events.clone();
    std::thread::spawn(move || listen(io::stdin().lock(), &lines));
    let path = super::socket_path();
    serve(path.as_deref(), &events, &heard, &mut io::stdout())
}

fn listen(mut from: impl io::BufRead, events: &Sender<Event>) {
    loop {
        let mut line = Vec::new();
        let read = from
            .by_ref()
            .take(wire::LONGEST)
            .read_until(b'\n', &mut line);
        let more = read.is_ok_and(|read| read > 0);
        let event = if more {
            // What isn't text isn't JSON either, and is told so.
            Event::Line(String::from_utf8(line).unwrap_or_else(|_| "?".to_owned()))
        } else {
            Event::End
        };
        if events.send(event).is_err() || !more {
            return;
        }
    }
}

fn serve(
    path: Option<&Path>,
    events: &Sender<Event>,
    heard: &Receiver<Event>,
    out: &mut impl io::Write,
) -> io::Result<()> {
    let mut session = Session::default();
    // The line that says the app is here.
    let mut here: Option<UnixStream> = None;
    // The questions being answered, by the id they came with.
    let mut waiting: HashMap<Box<str>, UnixStream> = HashMap::new();
    while let Ok(event) = heard.recv() {
        let say = match event {
            Event::End => break,
            // Given up on: nothing more is said of it.
            Event::Done(call, _) if waiting.remove(&call.id).is_none() => None,
            Event::Done(call, said) => Some(call.answered(&said)),
            Event::Line(line) => match session.hear(&line) {
                Heard::Nothing => None,
                Heard::Say(answer) => Some(answer),
                Heard::Cancelled(id) => {
                    if let Some(asked) = waiting.remove(&id) {
                        // Gone already is as good.
                        asked.shutdown(Shutdown::Both).ok();
                    }
                    None
                }
                Heard::Call(call) => {
                    let asked = path.map(|path| ask(path, session.app(), &call));
                    match asked {
                        Some(Ok((stream, kept))) => {
                            // The map's own copy: the call goes with its answer.
                            waiting.insert(call.id.clone(), kept);
                            let events = events.clone();
                            std::thread::spawn(move || {
                                let said = answer(stream);
                                // The program is ending.
                                events.send(Event::Done(call, said)).ok();
                            });
                            None
                        }
                        Some(Err(_)) | None => Some(call.answered(&Said::failed(CLOSED))),
                    }
                }
            },
        };
        if let Some(line) = say {
            writeln!(out, "{line}")?;
            out.flush()?;
        }
        if !here.as_ref().is_some_and(is_open) {
            here = path.and_then(|path| say_here(path, &session));
        }
    }
    Ok(())
}

/// Tells the open app that this one is here, if it is open. Tried again
/// as the other app next says something, never on a clock.
fn say_here(path: &Path, session: &Session) -> Option<UnixStream> {
    let mut stream = UnixStream::connect(path).ok()?;
    writeln!(stream, "{}", wire::here(session.app())).ok()?;
    stream.set_nonblocking(true).ok()?;
    Some(stream)
}

/// Whether the app at the other end still listens. It never says anything
/// on this line, so it has either ended or has nothing to read.
fn is_open(mut stream: &UnixStream) -> bool {
    matches!(stream.read(&mut [0]), Err(why) if why.kind() == io::ErrorKind::WouldBlock)
}

/// Asks the open app, on a line of its own: to read from, and to end.
fn ask(path: &Path, app: &str, call: &Call) -> io::Result<(UnixStream, UnixStream)> {
    let mut stream = UnixStream::connect(path)?;
    writeln!(stream, "{}", wire::ask(app, call))?;
    let kept = stream.try_clone()?;
    Ok((stream, kept))
}

fn answer(stream: UnixStream) -> Said {
    let mut line = String::new();
    BufReader::new(stream)
        .read_line(&mut line)
        .ok()
        .and_then(|_| wire::answered(&line))
        .unwrap_or_else(|| {
            Said::failed(
                "Sequelizer was closed, or stopped letting other AI apps ask, before it answered",
            )
        })
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;

    use super::*;

    /// Hears `lines`, with what answers at `path`; every line said back.
    fn said(path: Option<&Path>, lines: &[&str], answers: usize) -> String {
        let (events, heard) = channel();
        for line in lines {
            events.send(Event::Line((*line).to_owned())).unwrap();
        }
        let mut out = Ended {
            text: Vec::new(),
            left: answers,
            events: events.clone(),
        };
        serve(path, &events, &heard, &mut out).unwrap();
        String::from_utf8(out.text).unwrap()
    }

    /// Ends the program once it has said enough.
    struct Ended {
        text: Vec<u8>,
        left: usize,
        events: Sender<Event>,
    }

    impl io::Write for Ended {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.text.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.left = self.left.saturating_sub(1);
            if self.left == 0 {
                self.events.send(Event::End).unwrap();
            }
            Ok(())
        }
    }

    const CALL: &str = r#"{"id":1,"method":"tools/call","params":{"name":"list_databases"}}"#;

    #[test]
    fn with_sequelizer_closed_it_still_says_what_there_is_and_why_nothing_runs() {
        let nowhere = std::env::temp_dir().join("sqz-nobody-listens.sock");
        let list = r#"{"id":0,"method":"tools/list"}"#;
        for path in [None, Some(&*nowhere)] {
            let out = said(path, &[list, CALL], 2);
            assert!(out.contains("open_in_query"), "{out}");
            assert!(
                out.contains("isn’t open") && out.contains("\"isError\":true"),
                "{out}"
            );
        }
    }

    #[test]
    fn a_question_goes_to_the_open_app_and_one_given_up_on_is_not_answered() {
        let folder = std::env::temp_dir().join(format!("sqz-help-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("h.sock");
        std::fs::remove_file(&path).ok();
        let listener = UnixListener::bind(&path).unwrap();
        let app = std::thread::spawn(move || {
            let mut here = Vec::new();
            for stream in listener.incoming() {
                let stream = stream.unwrap();
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                match wire::asked(&line) {
                    Some(wire::Asked::Here(_)) => here.push(stream),
                    Some(wire::Asked::Tool(asked)) if &*asked.tool == "list_databases" => {
                        writeln!(&stream, "{}", wire::answer(&Said::ok("shop".into()))).unwrap();
                        return here.len();
                    }
                    // Left unanswered: the helper ends it when it is given up on.
                    Some(wire::Asked::Tool(_)) => {
                        assert_eq!((&stream).read(&mut [0]).unwrap(), 0);
                    }
                    None => panic!("{line}"),
                }
            }
            0
        });
        let slow = r#"{"id":"s","method":"tools/call","params":{"name":"explain"}}"#;
        let give_up = r#"{"method":"notifications/cancelled","params":{"requestId":"s"}}"#;
        let out = said(Some(&path), &[slow, give_up, CALL], 1);
        assert_eq!(out.lines().count(), 1, "{out}");
        assert!(out.contains("\"id\":1") && out.contains("shop"), "{out}");
        // It said it was here once, and no more while that line was open.
        assert_eq!(app.join().unwrap(), 1);
        std::fs::remove_dir_all(folder).ok();
    }

    #[test]
    fn what_is_no_text_is_passed_on_as_nonsense_and_the_end_ends_it() {
        let (events, heard) = channel();
        listen(&b"\xff\xfe\n{}\n"[..], &events);
        let all: Vec<Event> = heard.try_iter().collect();
        assert!(matches!(
            &*all,
            [Event::Line(odd), Event::Line(_), Event::End] if odd == "?"
        ));
    }
}
