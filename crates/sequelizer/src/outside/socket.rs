//! Where the helpers other AI apps start reach the open app: a socket in
//! Sequelizer's own folder that only this person's programs can open, and
//! checked once more as each connects. It runs on the IO thread.

use std::io;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::Path;
use std::time::Duration;

use sequelizer_mcp::{Said, wire};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use tokio::task::JoinSet;

use super::Event;

/// The most lines open at once: more than any person's apps, and few
/// enough that a program gone wrong can't take every file the app may open.
const MOST: usize = 64;

/// Listens at `path` until it is dropped, and every line with it. The file
/// stays behind then; nothing answers there, and the next to listen takes
/// its place. Only one copy of the app has the store, so only one is here.
pub(super) async fn listen(path: &Path, events: &UnboundedSender<Event>) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(why) if why.kind() != io::ErrorKind::NotFound => return Err(why),
        Ok(()) | Err(_) => {}
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    let person = std::fs::metadata(path)?.uid();
    let mut lines = JoinSet::new();
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            // Out of files, most likely: it passes, and must not spin.
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        while lines.try_join_next().is_some() {}
        let theirs = stream.peer_cred().is_ok_and(|peer| peer.uid() == person);
        if theirs && lines.len() < MOST {
            // Another end of the same queue.
            lines.spawn(hear(stream, events.clone()));
        }
    }
}

/// Says an app has gone, however its line ends.
struct Here<'a> {
    app: Box<str>,
    events: &'a UnboundedSender<Event>,
}

impl Drop for Here<'_> {
    fn drop(&mut self) {
        // Nobody listens once it is turned off.
        self.events
            .send(Event::Left(std::mem::take(&mut self.app)))
            .ok();
    }
}

/// One line from a helper: that its app is here, kept open while it is;
/// or one question, and its answer.
async fn hear(stream: UnixStream, events: UnboundedSender<Event>) {
    let (read, mut write) = stream.into_split();
    let mut read = BufReader::new(read.take(wire::LONGEST));
    let mut line = String::new();
    // Gone, or no text: nothing to answer.
    if read.read_line(&mut line).await.is_err() {
        return;
    }
    match wire::asked(&line) {
        Some(wire::Asked::Here(app)) => {
            // One copy for who is connected, one to say it has gone.
            if events.send(Event::Came(app.clone())).is_err() {
                return;
            }
            let _here = Here {
                app,
                events: &events,
            };
            // Ends with the helper, whatever more it says.
            tokio::io::copy(&mut read, &mut tokio::io::sink())
                .await
                .ok();
        }
        Some(wire::Asked::Tool(request)) => {
            let (reply, answer) = oneshot::channel();
            if events.send(Event::Asked(request, reply)).is_err() {
                return;
            }
            let Ok(said) = answer.await else {
                return;
            };
            say(&mut write, &said).await;
        }
        None => {
            say(
                &mut write,
                &Said::failed("Sequelizer didn’t understand that"),
            )
            .await;
        }
    }
}

async fn say(write: &mut tokio::net::unix::OwnedWriteHalf, said: &Said) {
    let line = wire::answer(said) + "\n";
    // The helper gave up on it: nobody to tell.
    write.write_all(line.as_bytes()).await.ok();
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::os::unix::net::UnixStream;
    use std::time::Instant;

    use tokio::sync::mpsc::unbounded_channel;

    use super::*;
    use crate::io::Io;

    fn next(heard: &mut tokio::sync::mpsc::UnboundedReceiver<Event>) -> Event {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(event) = heard.try_recv() {
                return event;
            }
            assert!(Instant::now() < deadline, "nothing heard");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn connect(path: &Path) -> UnixStream {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match UnixStream::connect(path) {
                Ok(stream) => return stream,
                Err(why) => assert!(Instant::now() < deadline, "{why}"),
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// A question is answered where it came from; an app is here until its
    /// line ends; turned off, every line ends with it.
    #[test]
    fn each_line_is_heard_and_all_end_when_it_is_turned_off() {
        // Short: a socket's path may be 104 bytes at most.
        let folder = std::env::temp_dir().join(format!("sqz-sock-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("s.sock");
        // One left behind by a copy that ended badly.
        std::fs::write(&path, "").unwrap();
        let io = Io::start().unwrap();
        let (events, mut heard) = unbounded_channel();
        let at = path.clone();
        let listening = io.spawn(async move { listen(&at, &events).await });

        let mut here = connect(&path);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        writeln!(here, "{}", wire::here("Claude Code")).unwrap();
        assert!(matches!(next(&mut heard), Event::Came(app) if &*app == "Claude Code"));

        let mut asking = connect(&path);
        writeln!(asking, r#"{{"app":"Claude Code","tool":"list_databases"}}"#).unwrap();
        let Event::Asked(request, reply) = next(&mut heard) else {
            panic!("no question");
        };
        assert_eq!(&*request.tool, "list_databases");
        reply.send(Said::ok("none\nyet".to_owned())).unwrap();
        let mut line = String::new();
        BufReader::new(asking).read_line(&mut line).unwrap();
        assert_eq!(
            wire::answered(&line),
            Some(Said::ok("none\nyet".to_owned()))
        );

        let mut odd = connect(&path);
        writeln!(odd, "GET / HTTP/1.1").unwrap();
        let mut line = String::new();
        BufReader::new(odd).read_line(&mut line).unwrap();
        assert!(wire::answered(&line).unwrap().failed);

        // Another that ends by itself.
        let mut other = connect(&path);
        writeln!(other, "{}", wire::here("Cursor")).unwrap();
        assert!(matches!(next(&mut heard), Event::Came(_)));
        drop(other);
        assert!(matches!(next(&mut heard), Event::Left(app) if &*app == "Cursor"));

        listening.abort();
        assert!(matches!(next(&mut heard), Event::Left(app) if &*app == "Claude Code"));
        let mut line = String::new();
        assert_eq!(BufReader::new(here).read_line(&mut line).unwrap(), 0);
        assert!(UnixStream::connect(&path).is_err());
        drop(io);
        std::fs::remove_dir_all(folder).ok();
    }
}
