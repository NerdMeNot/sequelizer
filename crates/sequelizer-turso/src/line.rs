//! The way to the server: a task on the IO runtime that asks one thing at
//! a time and holds the person's transaction.
//!
//! Over HTTP a transaction is a baton, handed back with each answer and
//! good once. So it has one owner, this task; a thread asks it over a
//! channel and is told as the answer arrives. Nobody listening any more,
//! or a press of Stop, hangs up, and the server then stops its work.

use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use reqwest::{Client, Response, StatusCode, redirect};
use sequelizer_engine::ConnectProblem;
use sequelizer_engine::json;
use sequelizer_sqlite::{Error, Result};
use tokio::sync::{Notify, mpsc, oneshot, watch};

use crate::address::Address;
use crate::wire::{Baton, baton, failure, garbled};

/// How long a server may take to be reached.
const REACHING: Duration = Duration::from_secs(10);

/// How often a connection that says nothing is asked whether it is there:
/// a query may take long, a server that is gone never answers.
const STILL_THERE: Duration = Duration::from_secs(30);

/// In whose stream something is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Whose {
    /// One of its own, for reading.
    Alone,
    /// One of its own, with a transaction that ends with it.
    Own,
    /// The person's, with the transaction they have open.
    Theirs,
}

/// Why an answer stopped short.
#[derive(Debug)]
pub enum Cut {
    /// It took longer than it was given.
    TooLong,
    /// The person stopped it.
    Stopped,
    Wrong(Error),
}

impl Cut {
    /// With what a stop did besides, where their transaction ended too.
    fn told(self, is_undone: bool) -> Self {
        match self {
            Self::Stopped if is_undone => Self::Wrong(Error::stopped(
                "stopped, and the transaction it was in ended with it. If it had changed anything, \
                 Turso may let nobody else write for a few minutes, until it gives up on the query",
            )),
            Self::Stopped => Self::Wrong(Error::stopped("interrupted")),
            cut => cut,
        }
    }
}

impl From<Error> for Cut {
    fn from(error: Error) -> Self {
        Self::Wrong(error)
    }
}

#[derive(Debug)]
pub enum Asked {
    /// A batch, its answer told as it is made, whole lines at a time.
    Steps {
        batch: String,
        whose: Whose,
        limit: Option<Duration>,
        lines: mpsc::Sender<std::result::Result<String, Cut>>,
    },
    /// Requests, comma after comma, answered together.
    Requests {
        requests: String,
        whose: Whose,
        limit: Option<Duration>,
        reply: oneshot::Sender<std::result::Result<json::Value, Cut>>,
    },
}

pub struct Line {
    client: Client,
    has_token: bool,
    address: Address,
    /// Where the person's transaction goes on.
    theirs: Option<Baton>,
    /// Whether they have one open, for whoever asks.
    open: watch::Sender<bool>,
    stop: Arc<Notify>,
}

impl Line {
    pub fn new(
        address: Address,
        token: Option<&str>,
        open: watch::Sender<bool>,
        stop: Arc<Notify>,
    ) -> Result<Self> {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        if let Some(token) = token {
            let mut token = HeaderValue::try_from(format!("Bearer {token}")).map_err(|_| {
                server(
                    ConnectProblem::PasswordRefused,
                    "the auth token has characters no token has: copy it again",
                )
            })?;
            // Never shown, whatever prints the request.
            token.set_sensitive(true);
            headers.insert(AUTHORIZATION, token);
        }
        let client = Client::builder()
            .default_headers(headers)
            .connect_timeout(REACHING)
            .tcp_keepalive(STILL_THERE)
            // The token goes to the address the person gave, and nowhere else.
            .redirect(redirect::Policy::none())
            .build()
            .map_err(|error| lost(&error, &address))?;
        Ok(Self {
            client,
            has_token: token.is_some(),
            address,
            theirs: None,
            open,
            stop,
        })
    }

    /// Answers until nobody can ask, then undoes what is left open.
    pub async fn serve(mut self, mut asked: mpsc::Receiver<Asked>) {
        // A pointer copy: what is asked holds the line itself.
        let stop = Arc::clone(&self.stop);
        while let Some(asked) = asked.recv().await {
            let was_open = self.theirs.is_some();
            match asked {
                Asked::Steps {
                    batch,
                    whose,
                    limit,
                    lines,
                } => {
                    let mut own = None;
                    let cut = tokio::select! {
                        done = within(limit, self.steps(&batch, whose, &lines, &mut own)) => done.err(),
                        () = stop.notified() => Some(Cut::Stopped),
                        () = lines.closed() => None,
                    };
                    self.open.send_replace(self.theirs.is_some());
                    if let Some(cut) = cut.map(|cut| cut.told(was_open && self.theirs.is_none())) {
                        // Whoever asked may have gone.
                        lines.send(Err(cut)).await.ok();
                    }
                    if let Some(own) = own {
                        self.close(&own);
                    }
                }
                Asked::Requests {
                    requests,
                    whose,
                    limit,
                    reply,
                } => {
                    let done = tokio::select! {
                        done = within(limit, self.requests(&requests, whose)) => done,
                        () = stop.notified() => Err(Cut::Stopped),
                    };
                    self.open.send_replace(self.theirs.is_some());
                    // As above.
                    reply
                        .send(done.map_err(|cut| cut.told(was_open && self.theirs.is_none())))
                        .ok();
                }
            }
        }
        if let Some(theirs) = self.theirs.take() {
            let end = r#"{"type":"close"}"#;
            // It undoes itself soon after, were this not to arrive.
            self.post(Some(&theirs), "v3/pipeline", &with(Some(&theirs), end))
                .await
                .ok();
        }
    }

    /// Ends a stream. Left to itself it would hold one of the few
    /// connections a server has, and any transaction it was in, for
    /// seconds more.
    fn close(&self, own: &Baton) {
        // Nowhere safe to say so: the server ends it by itself.
        let Ok(url) = self.at(Some(own), "v3/pipeline") else {
            return;
        };
        let request = self.client.post(url);
        let request = request.body(with(Some(own), r#"{"type":"close"}"#));
        // Nobody waits for it, and the server ends it by itself if it fails.
        drop(tokio::spawn(request.send()));
    }

    /// `own` is where a stream of its own goes on, once that is known.
    async fn steps(
        &mut self,
        batch: &str,
        whose: Whose,
        lines: &mpsc::Sender<std::result::Result<String, Cut>>,
        own: &mut Option<Baton>,
    ) -> Result<()> {
        let theirs = match whose {
            // Good once: what the answer starts with takes its place.
            Whose::Theirs => self.theirs.take(),
            Whose::Alone | Whose::Own => None,
        };
        let was_open = theirs.is_some();
        let at = theirs
            .as_ref()
            .map_or_else(|| "null".to_owned(), |t| json::quoted(&t.baton));
        let body = format!(r#"{{"baton":{at},"batch":{batch}}}"#);
        let sent = self.post(theirs.as_ref(), "v3/cursor", &body).await;
        let mut answer = sent.map_err(|error| ended(error, was_open))?;
        let mut kept = Vec::new();
        let mut is_first = true;
        while let Some(piece) = answer
            .chunk()
            .await
            .map_err(|error| lost(&error, &self.address))?
        {
            let Some(end) = piece.iter().rposition(|byte| *byte == b'\n') else {
                kept.extend_from_slice(&piece);
                continue;
            };
            let (ended, rest) = piece.split_at(end + 1);
            kept.extend_from_slice(ended);
            let ended = std::mem::replace(&mut kept, rest.to_vec());
            let ended = String::from_utf8(ended).map_err(|_| garbled())?;
            if is_first {
                is_first = false;
                let first = ended.lines().next().and_then(json::read);
                let goes_on = baton(&first.ok_or_else(garbled)?);
                match whose {
                    Whose::Theirs if was_open => self.theirs = goes_on,
                    Whose::Alone | Whose::Own => *own = goes_on,
                    Whose::Theirs => {}
                }
            }
            if lines.send(Ok(ended)).await.is_err() {
                return Ok(());
            }
        }
        if !kept.is_empty() {
            let last = String::from_utf8(kept).map_err(|_| garbled())?;
            // As above.
            lines.send(Ok(last)).await.ok();
        }
        Ok(())
    }

    async fn requests(&mut self, requests: &str, whose: Whose) -> Result<json::Value> {
        let (theirs, last) = match whose {
            Whose::Theirs => (self.theirs.take(), r#"{"type":"get_autocommit"}"#),
            Whose::Alone | Whose::Own => (None, r#"{"type":"close"}"#),
        };
        let was_open = theirs.is_some();
        let body = with(theirs.as_ref(), &format!("{requests},{last}"));
        let sent = self.post(theirs.as_ref(), "v3/pipeline", &body).await;
        let answer = sent.map_err(|error| ended(error, was_open))?;
        let text = answer
            .text()
            .await
            .map_err(|error| lost(&error, &self.address))?;
        let answer = json::read(&text).ok_or_else(garbled)?;
        if whose == Whose::Theirs {
            let results = answer.get("results").map_or(&[][..], json::Value::list);
            let is_open = results
                .last()
                .and_then(|last| last.get("response")?.get("is_autocommit")?.text())
                == Some("false");
            match baton(&answer) {
                Some(goes_on) if !is_open => self.close(&goes_on),
                goes_on => self.theirs = goes_on,
            }
        }
        Ok(answer)
    }

    fn at(&self, stream: Option<&Baton>, path: &str) -> Result<String> {
        let base = stream.and_then(|stream| stream.base.as_deref());
        goes_on_at(&self.address.url, base, path)
    }

    async fn post(&self, stream: Option<&Baton>, path: &str, body: &str) -> Result<Response> {
        let answer = self
            .client
            .post(self.at(stream, path)?)
            // The request keeps its body until it is sent.
            .body(body.to_owned())
            .send()
            .await
            .map_err(|error| lost(&error, &self.address))?;
        let status = answer.status();
        if status.is_success() {
            return Ok(answer);
        }
        // What it said is worth having, and nothing to fail over.
        let words = answer.text().await.unwrap_or_default();
        Err(refused(&self.address.host, self.has_token, status, &words))
    }
}

/// Where a stream goes on: at `base`, where the server named another place
/// for it, else at the database's own `address`. The auth token goes there
/// too, so never without encryption where the address has it.
fn goes_on_at(address: &str, base: Option<&str>, path: &str) -> Result<String> {
    let base = base.unwrap_or(address);
    if address.starts_with("https://") && !base.starts_with("https://") {
        return Err(Error::Unexpected(
            "the server asked to go on without encryption, which would show your auth token".into(),
        ));
    }
    Ok(format!("{}/{path}", base.trim_end_matches('/')))
}

/// Why `host` turned a request down.
fn refused(host: &str, has_token: bool, status: StatusCode, words: &str) -> Error {
    let has = |what| words.contains(what);
    match status {
        StatusCode::UNAUTHORIZED if !has_token => server(
            ConnectProblem::PasswordNeeded,
            "the server asks for an auth token",
        ),
        StatusCode::FORBIDDEN => server(
            ConnectProblem::NotAllowed,
            "this auth token may not do that: it only reads",
        ),
        // Turso's cloud says so with another status.
        status if status == StatusCode::UNAUTHORIZED || has("JWT error") => server(
            ConnectProblem::PasswordRefused,
            "the server didn't take the auth token: it may have run out, or be another database's",
        ),
        // Only one that has gone on from an answer is told so.
        _ if LET_GO.iter().any(|said| has(said)) => Error::Unexpected(EXPIRED.into()),
        // The second is Turso's cloud, of an address nobody has.
        status if status == StatusCode::NOT_FOUND || has("no route configured") => server(
            ConnectProblem::NoSuchDatabase,
            format!("there is no database at {host}"),
        ),
        status => {
            let said = json::read(words);
            match said.as_ref().and_then(|said| said.get("error")) {
                Some(error) => failure(Some(error)),
                None => server(
                    ConnectProblem::Other,
                    format!("{host} answered {status}, not as a libSQL server does"),
                ),
            }
        }
    }
}

const EXPIRED: &str = "the server has let go of this";

/// How servers say that of a stream: Turso's cloud first, then libSQL's own.
const LET_GO: [&str; 3] = ["stream not found", "STREAM_EXPIRED", "invalid baton"];

/// What came of a transaction the server no longer knows, or can't be
/// asked about.
fn ended(error: Error, was_open: bool) -> Error {
    let look =
        |why| format!("{why}. Your transaction was open: look whether its changes were kept");
    match error {
        error if !was_open => error,
        Error::Unexpected(why) if &*why == EXPIRED => is_over(),
        Error::Server { why, problem } => server(problem, look(why)),
        Error::Unanswered(why) => Error::Unanswered(look(why).into()),
        error => error,
    }
}

pub fn is_over() -> Error {
    Error::Unexpected(
        "the server ended your transaction, as it does with one left waiting for a few seconds: \
         nothing in it was kept. Run its statements together, from BEGIN to COMMIT"
            .into(),
    )
}

async fn within<T>(
    limit: Option<Duration>,
    work: impl Future<Output = Result<T>>,
) -> std::result::Result<T, Cut> {
    match limit {
        Some(limit) => tokio::time::timeout(limit, work)
            .await
            .map_err(|_| Cut::TooLong)?
            .map_err(Cut::from),
        None => Ok(work.await?),
    }
}

fn with(stream: Option<&Baton>, requests: &str) -> String {
    let at = stream.map_or_else(|| "null".to_owned(), |stream| json::quoted(&stream.baton));
    format!(r#"{{"baton":{at},"requests":[{requests}]}}"#)
}

fn server(problem: ConnectProblem, why: impl Into<Box<str>>) -> Error {
    Error::Server {
        why: why.into(),
        problem,
    }
}

/// Why the server couldn't be asked. Its address is said without what
/// else the request held.
fn lost(error: &reqwest::Error, address: &Address) -> Error {
    let host = &address.host;
    let mut why = String::new();
    let mut from: Option<&dyn std::error::Error> = std::error::Error::source(error);
    while let Some(cause) = from {
        why = format!("{why} {cause}").to_lowercase();
        from = cause.source();
    }
    if !error.is_connect() {
        return Error::Unanswered(
            format!("{host} stopped answering before it said how that went").into(),
        );
    }
    let (problem, words) = if why.contains("dns") || why.contains("lookup") {
        (
            ConnectProblem::UnknownHost,
            format!("there is no server called {host}"),
        )
    } else if why.contains("corrupt message") {
        (
            ConnectProblem::NoTls,
            format!("{host} answers, but not encrypted: start its address with http://"),
        )
    } else if why.contains("certificate") || why.contains("tls") || why.contains("handshake") {
        (
            ConnectProblem::Tls,
            format!("the secure connection to {host} failed"),
        )
    } else if error.is_timeout() || why.contains("timed out") {
        (
            ConnectProblem::TimedOut,
            format!("{host} didn't answer within {} seconds", REACHING.as_secs()),
        )
    } else {
        (
            ConnectProblem::Unreachable,
            format!("nothing answers at {host}"),
        )
    };
    server(problem, words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_says_what_became_of_the_transaction() {
        let told = |is_undone| match Cut::Stopped.told(is_undone) {
            Cut::Wrong(error) => {
                assert!(error.interrupted(), "{error}");
                error.to_string()
            }
            _ => panic!("not told"),
        };
        assert!(!told(false).contains("transaction"));
        assert!(told(true).contains("ended with it"));
        assert!(told(true).contains("nobody else write"));
    }

    #[test]
    fn a_stream_never_goes_on_without_the_encryption_it_began_with() {
        let shop = "https://shop.turso.io/";
        let at = |address, base| goes_on_at(address, base, "v3/pipeline").ok();
        assert_eq!(at(shop, None).unwrap(), "https://shop.turso.io/v3/pipeline");
        assert_eq!(
            at(shop, Some("https://one.turso.io")).unwrap(),
            "https://one.turso.io/v3/pipeline"
        );
        assert_eq!(at(shop, Some("http://one.turso.io")), None);
        assert_eq!(at(shop, Some("one.turso.io")), None);
        // One that never had it, on this Mac.
        assert!(at("http://127.0.0.1:8080/", Some("http://127.0.0.1:8081")).is_some());
    }

    #[test]
    fn a_refusal_is_told_apart_whichever_server_words_it() {
        let problem = |status, words| {
            let status = StatusCode::from_u16(status).unwrap();
            refused("shop.turso.io", true, status, words).connect_problem()
        };
        for (status, words, is) in [
            (401, "", ConnectProblem::PasswordRefused),
            (
                400,
                r#"{"error":"JWT error: Base64 error: Invalid last symbol 121, offset 1."}"#,
                ConnectProblem::PasswordRefused,
            ),
            (403, "", ConnectProblem::NotAllowed),
            (404, "", ConnectProblem::NoSuchDatabase),
            (
                502,
                r#"{"error":"no route configured for host shop.turso.io"}"#,
                ConnectProblem::NoSuchDatabase,
            ),
            (502, "<html>", ConnectProblem::Other),
        ] {
            assert_eq!(problem(status, words), is, "{status} {words}");
        }
        for (status, words) in [
            (404, r#"{"error":"stream not found: 9ec24e30:160d0be"}"#),
            (
                400,
                r#"{"message":"The stream has expired","code":"STREAM_EXPIRED"}"#,
            ),
        ] {
            let status = StatusCode::from_u16(status).unwrap();
            let error = ended(refused("shop.turso.io", true, status, words), true);
            assert!(
                error.to_string().contains("nothing in it was kept"),
                "{error}"
            );
        }
    }
}
