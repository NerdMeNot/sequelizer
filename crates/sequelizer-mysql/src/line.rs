//! A connection as a task on the IO runtime that asks one thing at a time,
//! and the way a thread asks it.
//!
//! A result is handed on as it is read, and read no faster: rows nobody
//! has asked for yet wait on the server's side of the socket. A result let
//! go of is stopped there by another connection (`KILL QUERY`), and what
//! was still on its way is read past, so the next question finds the
//! connection as it should be.

use std::sync::Arc;
use std::time::Duration;

use tokio::runtime::Handle;
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::door::{Door, In};
use crate::error::code::{INTERRUPTED, TOOK_TOO_LONG};
use crate::socket::Socket;
use crate::wire::{
    Column, Done, QUERY, QUIT, Reader, Start, done, failure, garbled, is_end, start,
};
use crate::{Error, Result};

/// Rows handed on at once, and how many such lots may wait.
const LOT: usize = 64 * 1024;
const WAITING: usize = 2;
/// How long a result may wait to be read on before it is let go of: until
/// then nobody can change the tables it reads.
const HELD: Duration = Duration::from_secs(120);
/// What is left of a result is read past for this long before the server
/// is told to stop.
const PATIENCE: Duration = Duration::from_millis(50);

/// A row's values as text; `None` is NULL.
pub type Row = Box<[Option<Box<str>>]>;

/// Rows as they came, one after another.
#[derive(Debug, Default)]
pub struct Lot {
    bytes: Vec<u8>,
    /// Where each row ends.
    ends: Vec<usize>,
}

impl Lot {
    pub fn rows(&self) -> impl Iterator<Item = Reader<'_>> {
        let starts = std::iter::once(0).chain(self.ends.iter().copied());
        starts
            .zip(&self.ends)
            .map(|(start, end)| Reader(self.bytes.get(start..*end).unwrap_or_default()))
    }
}

/// An answer, a part at a time.
#[derive(Debug)]
pub enum Heard {
    Columns(Vec<Column>),
    Rows(Lot),
    Done(Done),
    /// Nobody read on for too long: the rest has to be asked for again.
    LetGo,
}

struct Asked {
    sql: Box<str>,
    limit: Option<Duration>,
    heard: mpsc::Sender<Result<Heard>>,
}

/// Why the rest of an answer isn't wanted.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Cut {
    /// Nobody listens.
    Left,
    Stopped,
    TooLong,
    /// Read past since the first result was whole.
    Held,
}

struct Task {
    socket: Socket,
    door: Arc<Door>,
    id: u32,
    stop: Arc<Notify>,
    open: watch::Sender<bool>,
}

impl Task {
    async fn serve(mut self, mut asked: mpsc::Receiver<Asked>, ended: watch::Sender<bool>) {
        loop {
            let next = tokio::select! {
                // Nothing is said unasked but why it is closing.
                _ = self.socket.fill() => break,
                next = asked.recv() => next,
            };
            let Some(next) = next else {
                // Closed politely, or left: either way it is over.
                self.socket.ask(QUIT, "").await.ok();
                break;
            };
            let Asked { sql, limit, heard } = next;
            if let Err(error) = self.run(&sql, limit, &heard).await {
                let is_over = matches!(error, Error::Network(_) | Error::Unexpected(_));
                // Nobody may listen any more.
                heard.send(Err(error)).await.ok();
                if is_over {
                    break;
                }
            }
        }
        // First: who is told of a failure looks whether it ended.
        ended.send_replace(true);
        self.open.send_replace(false);
    }

    /// Runs one statement to its end, telling `heard` as it goes.
    async fn run(
        &mut self,
        sql: &str,
        limit: Option<Duration>,
        heard: &mpsc::Sender<Result<Heard>>,
    ) -> Result<()> {
        // A pointer copy: what is run borrows the task.
        let stopped = Arc::clone(&self.stop);
        let until = limit.map(|limit| Instant::now() + limit);
        self.socket.ask(QUERY, sql).await?;
        let mut answer = Answering::default();
        let cut = loop {
            tokio::select! {
                step = answer.next(&mut self.socket) => match step? {
                    Step::Tell(told) => {
                        if let Heard::Done(done) = &told {
                            self.open.send_replace(done.in_transaction);
                        }
                        let is_done = matches!(told, Heard::Done(_));
                        match timeout(HELD, heard.send(Ok(told))).await {
                            // What it did is done, heard or not.
                            Ok(_) if is_done => return Ok(()),
                            Ok(Ok(())) => {}
                            Ok(Err(_)) => break Cut::Left,
                            Err(_) => break Cut::Held,
                        }
                    }
                    Step::Failed(error) => {
                        self.look_again().await?;
                        return Err(told(error, limit));
                    }
                },
                () = stopped.notified() => break Cut::Stopped,
                () = at(until) => break Cut::TooLong,
                () = heard.closed() => break Cut::Left,
            }
        };
        let last = self.read_past(&mut answer).await?;
        match cut {
            Cut::Left => Ok(()),
            Cut::Held => {
                // Still nobody, perhaps.
                heard.send(Ok(Heard::LetGo)).await.ok();
                Ok(())
            }
            Cut::TooLong => Err(Error::TooLong(limit.map_or(0, |limit| limit.as_secs()))),
            // It may have ended by itself just then, and well.
            Cut::Stopped => Err(match last {
                Some(error) if error.interrupted() => error,
                _ => Error::Server {
                    code: INTERRUPTED,
                    state: "70100".into(),
                    message: "Query execution was interrupted".into(),
                    at: None,
                },
            }),
        }
    }

    /// Reads what is left, having the server stop unless that is quick.
    /// What it failed with, if it did.
    async fn read_past(&mut self, answer: &mut Answering) -> Result<Option<Error>> {
        let mut is_told = false;
        let wait = sleep(PATIENCE);
        tokio::pin!(wait);
        let failed = loop {
            tokio::select! {
                step = answer.next(&mut self.socket) => match step? {
                    Step::Tell(Heard::Done(done)) => {
                        self.open.send_replace(done.in_transaction);
                        break None;
                    }
                    Step::Tell(_) => {}
                    Step::Failed(error) => break Some(error),
                },
                () = &mut wait, if !is_told => {
                    is_told = true;
                    // Where it can't be told, the rest is read all the same.
                    kill(&self.door, self.id).await.ok();
                }
            }
        };
        if is_told {
            // A stop that came too late would end the next statement.
            self.settle().await?;
        } else if failed.is_some() {
            self.look_again().await?;
        }
        Ok(failed)
    }

    /// After a failure inside a transaction: a deadlock ends all of it, and
    /// the server's error doesn't say so. Taken for open still, the next
    /// change would be kept at once while its Roll back was offered.
    async fn look_again(&mut self) -> Result<()> {
        let is_open = *self.open.borrow();
        if is_open { self.settle().await } else { Ok(()) }
    }

    /// Asks for nothing, to hear how the session stands.
    async fn settle(&mut self) -> Result<()> {
        self.socket.ask(QUERY, "DO 0").await?;
        let packet = self.socket.packet().await?;
        if let Ok(Start::Done(done)) = start(&packet) {
            self.open.send_replace(done.in_transaction);
        }
        Ok(())
    }
}

/// Has the server stop what connection `id` runs.
async fn kill(door: &Door, id: u32) -> Result<()> {
    let In { mut socket, .. } = door.again().await?;
    socket.ask(QUERY, &format!("KILL QUERY {id}")).await?;
    let packet = socket.packet().await?;
    socket.ask(QUIT, "").await?;
    start(&packet).map(drop)
}

/// The server's own clock may end it first.
fn told(error: Error, limit: Option<Duration>) -> Error {
    match (error.code(), limit) {
        (Some(code), Some(limit)) if TOOK_TOO_LONG.contains(&code) => {
            Error::TooLong(limit.as_secs())
        }
        _ => error,
    }
}

async fn at(until: Option<Instant>) {
    match until {
        Some(until) => sleep_until(until).await,
        None => std::future::pending().await,
    }
}

enum Step {
    Tell(Heard),
    /// The statement failed; the connection is as it was.
    Failed(Error),
}

/// Where in an answer the reading is.
#[derive(Debug, Default)]
enum Place {
    #[default]
    Start,
    Columns {
        left: usize,
        /// They end with a packet of their own.
        ends: bool,
    },
    Rows,
}

/// An answer being read. Only the first result with rows is handed on: a
/// procedure may give several.
#[derive(Debug, Default)]
struct Answering {
    place: Place,
    columns: Vec<Column>,
    lot: Lot,
    has_rows: bool,
    is_later: bool,
}

impl Answering {
    /// The next thing worth telling. Given up on in the middle, it goes on
    /// from there.
    async fn next(&mut self, socket: &mut Socket) -> Result<Step> {
        loop {
            while let Some((first, length)) = socket.next() {
                if let Place::Rows = self.place
                    && first != 0xff
                    && !(first == 0xfe && length < 0x00ff_ffff)
                {
                    if self.is_later {
                        socket.take();
                        continue;
                    }
                    socket.take_into(&mut self.lot.bytes);
                    self.lot.ends.push(self.lot.bytes.len());
                    if self.lot.bytes.len() >= LOT {
                        return Ok(Step::Tell(Heard::Rows(std::mem::take(&mut self.lot))));
                    }
                    continue;
                }
                if !self.lot.ends.is_empty() {
                    // The rows before what ends them.
                    return Ok(Step::Tell(Heard::Rows(std::mem::take(&mut self.lot))));
                }
                let packet = socket.take().unwrap_or_default();
                if let Some(step) = self.hear(&packet, socket)? {
                    return Ok(step);
                }
            }
            if !self.lot.ends.is_empty() {
                // Nothing more is here yet: what is, may be looked at.
                return Ok(Step::Tell(Heard::Rows(std::mem::take(&mut self.lot))));
            }
            socket.fill().await?;
        }
    }

    /// Takes a packet that is no row.
    fn hear(&mut self, packet: &[u8], socket: &Socket) -> Result<Option<Step>> {
        if packet.first() == Some(&0xff) {
            return Ok(Some(Step::Failed(failure(packet))));
        }
        match &mut self.place {
            Place::Start => match start(packet) {
                Ok(Start::Done(done)) => return Ok(self.ended(done)),
                Ok(Start::Columns(left)) => {
                    self.place = Place::Columns {
                        left,
                        ends: !socket.no_eof,
                    };
                }
                Err(error @ Error::Refused(_)) => return Ok(Some(Step::Failed(error))),
                Err(error) => return Err(error),
            },
            Place::Columns { left: 0, .. } => return Ok(Some(self.told_columns())),
            Place::Columns { left, ends } => {
                self.columns.push(Column::read(packet, socket.says_more)?);
                *left -= 1;
                if *left == 0 && !*ends {
                    return Ok(Some(self.told_columns()));
                }
            }
            Place::Rows if is_end(packet) => {
                let end = if socket.no_eof {
                    done(packet)?
                } else {
                    old_end(packet).ok_or_else(garbled)?
                };
                self.is_later = true;
                return Ok(self.ended(end));
            }
            Place::Rows => return Err(garbled()),
        }
        Ok(None)
    }

    fn told_columns(&mut self) -> Step {
        self.place = Place::Rows;
        let columns = std::mem::take(&mut self.columns);
        if self.is_later {
            // Told as rows of nothing, which nobody minds.
            return Step::Tell(Heard::Rows(Lot::default()));
        }
        self.has_rows = true;
        Step::Tell(Heard::Columns(columns))
    }

    /// A result's end: the answer's, unless there are more.
    fn ended(&mut self, done: Done) -> Option<Step> {
        self.place = Place::Start;
        self.is_later |= self.has_rows;
        (!done.more_results).then_some(Step::Tell(Heard::Done(done)))
    }
}

/// The end of rows as servers put it before 5.7.5, and some still do.
fn old_end(packet: &[u8]) -> Option<Done> {
    let mut packet = Reader(packet.get(1..)?);
    let warnings = packet.short()?;
    // The same flags as anywhere, read by the same eyes.
    let status = packet.short()?.to_le_bytes();
    let warnings = warnings.to_le_bytes();
    done(&[&[0, 0, 0][..], &status, &warnings].concat()).ok()
}

/// Stops what a connection runs, from any thread.
#[derive(Debug, Clone)]
pub struct Canceller(Box<[Arc<Notify>]>);

impl Canceller {
    /// Nothing where nothing runs.
    pub fn cancel(&self) {
        for stop in &self.0 {
            stop.notify_waiters();
        }
    }

    /// Stops what either runs.
    #[must_use]
    pub fn and(self, other: Self) -> Self {
        Self(self.0.into_iter().chain(other.0).collect())
    }
}

/// A connection, for one thread to ask.
#[derive(Debug)]
pub struct Line {
    ask: mpsc::Sender<Asked>,
    io: Handle,
    stop: Arc<Notify>,
    open: watch::Receiver<bool>,
    ended: watch::Receiver<bool>,
}

/// An answer being listened to. Dropped, the rest of it is stopped.
#[derive(Debug)]
pub struct Answer<'l> {
    heard: mpsc::Receiver<Result<Heard>>,
    line: &'l Line,
}

impl Answer<'_> {
    pub fn next(&mut self) -> Result<Heard> {
        self.heard.blocking_recv().unwrap_or_else(|| Err(gone()))
    }

    /// The next part, unless it takes longer than `wait`.
    pub fn soon(&mut self, wait: Duration) -> Option<Result<Heard>> {
        let next = self
            .line
            .io
            .block_on(async { timeout(wait, self.heard.recv()).await });
        next.ok().map(|next| next.unwrap_or_else(|| Err(gone())))
    }
}

pub fn gone() -> Error {
    std::io::Error::new(
        std::io::ErrorKind::ConnectionReset,
        "the connection to the server was lost",
    )
    .into()
}

impl Line {
    /// Runs a connection that was let in, on `io`.
    pub fn over(io: &Handle, opened: In, door: Arc<Door>) -> Self {
        let (ask, asked) = mpsc::channel(1);
        let (told_open, open) = watch::channel(false);
        let (told_end, ended) = watch::channel(false);
        let stop = Arc::new(Notify::new());
        let id = opened.hello.id;
        let task = Task {
            socket: opened.socket,
            door,
            id,
            stop: Arc::clone(&stop),
            open: told_open,
        };
        // It ends once nobody can ask.
        drop(io.spawn(task.serve(asked, told_end)));
        Self {
            ask,
            io: io.clone(), // a handle
            stop,
            open,
            ended,
        }
    }

    pub fn canceller(&self) -> Canceller {
        Canceller([Arc::clone(&self.stop)].into())
    }

    /// Whether a transaction is open in it.
    pub fn is_open(&self) -> bool {
        *self.open.borrow()
    }

    pub fn ended(&self) -> watch::Receiver<bool> {
        self.ended.clone() // a handle
    }

    pub fn ask(&self, sql: &str, limit: Option<Duration>) -> Result<Answer<'_>> {
        let (tell, heard) = mpsc::channel(WAITING);
        let asked = Asked {
            // It goes to the task.
            sql: sql.into(),
            limit,
            heard: tell,
        };
        self.ask.blocking_send(asked).map_err(|_| gone())?;
        Ok(Answer { heard, line: self })
    }

    /// Runs a statement to its end, its rows left out.
    pub fn run(&self, sql: &str) -> Result<Done> {
        self.each(sql, None, &mut |_, _| Ok(()))
    }

    /// Runs a statement, `take` having each of its rows.
    pub fn each(
        &self,
        sql: &str,
        limit: Option<Duration>,
        take: &mut dyn FnMut(&[Column], Reader<'_>) -> Result<()>,
    ) -> Result<Done> {
        let mut answer = self.ask(sql, limit)?;
        let mut columns = Vec::new();
        loop {
            match answer.next()? {
                Heard::Columns(said) => columns = said,
                Heard::Rows(lot) => lot.rows().try_for_each(|row| take(&columns, row))?,
                Heard::Done(done) => return Ok(done),
                Heard::LetGo => return Err(gone()),
            }
        }
    }

    /// A short read's rows, whole values as text.
    pub fn rows(&self, sql: &str) -> Result<Vec<Row>> {
        self.rows_within(sql, None)
    }

    pub fn rows_within(&self, sql: &str, limit: Option<Duration>) -> Result<Vec<Row>> {
        let (mut rows, mut spare) = (Vec::new(), String::new());
        self.each(sql, limit, &mut |columns, row| {
            rows.push(texts(columns, row, &mut spare)?);
            Ok(())
        })?;
        Ok(rows)
    }
}

/// A row's values, whole, as they are shown.
pub fn texts(columns: &[Column], mut row: Reader<'_>, spare: &mut String) -> Result<Row> {
    columns
        .iter()
        .map(|column| {
            let value = row.cell().ok_or_else(garbled)?.bytes();
            Ok(value.map(|value| column.shown(value, spare).into()))
        })
        .collect()
}
