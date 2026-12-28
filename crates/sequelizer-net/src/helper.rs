//! A program of the person's own that opens a port to a database:
//! `kubectl port-forward`, AWS Session Manager, `cloud-sql-proxy`. Each
//! runs while a connection uses it, one for all that need the same, and
//! goes with the last of them, or with Sequelizer, however that ends.

use std::collections::HashMap;
use std::ffi::OsString;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use sequelizer_engine::ConnectProblem;
use sequelizer_engine::way::{Helper, is_instance};
use tokio::io::{AsyncBufReadExt as _, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command};
use tokio::sync::{OnceCell, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::WayFailure;

/// How long one may take until its port is open: signing in to a cloud
/// takes a few seconds.
const PATIENCE: Duration = Duration::from_secs(30);

/// Runs the program given, in a group of its own, and ends the whole group
/// once this program lets go of its input: on purpose, or because it is
/// gone. (The AWS command line starts another program, which it would
/// leave behind.) What it says comes back on one pipe. Nothing of the
/// person's is ever part of this text: it is given beside it.
const MINDER: &str = r#"
exec 3<&0 </dev/null 2>&1
"$@" 3<&- &
helper=$!
{
    trap '' TERM
    cat <&3
    kill -TERM 0
    sleep 2
    kill -KILL 0
} >/dev/null 2>&1 &
exec 3<&-
wait "$helper"
"#;

/// Where programs people install are, besides the `PATH`: an app opened
/// from the Finder isn't told of theirs.
const THEY_ARE_IN: [&str; 6] = [
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/opt/local/bin",
    "/opt/homebrew/share/google-cloud-sdk/bin",
    "/usr/local/share/google-cloud-sdk/bin",
    "/usr/local/sessionmanagerplugin/bin",
];

/// The same, in the person's own folder.
const AT_HOME: [&str; 7] = [
    ".local/bin",
    "bin",
    "google-cloud-sdk/bin",
    ".rd/bin",
    ".asdf/shims",
    ".local/share/mise/shims",
    ".proto/shims",
];

/// The `PATH` a program is started with.
#[must_use]
pub fn path() -> OsString {
    let now = std::env::var_os("PATH").unwrap_or_default();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let theirs = home
        .iter()
        .flat_map(|home| AT_HOME.iter().map(move |folder| home.join(folder)));
    let all = std::env::split_paths(&now)
        .chain(THEY_ARE_IN.iter().map(PathBuf::from))
        .chain(theirs);
    // One of the person's with a `:` in its name can't be said: as it was.
    std::env::join_paths(all).unwrap_or(now)
}

fn is_there(program: &str, path: &OsString) -> bool {
    std::env::split_paths(path).any(|folder| folder.join(program).is_file())
}

fn failed(message: impl Into<Box<str>>) -> WayFailure {
    WayFailure::new(ConnectProblem::HelperFailed, message)
}

/// What is started, and what it says once its port is open.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Job {
    args: Vec<String>,
    ready: &'static str,
}

/// The service and namespace in a host's name as the cluster gives it:
/// `shop-db.prod.svc.cluster.local`.
fn in_cluster(host: &str) -> (String, Option<&str>) {
    if host.contains('/') {
        return (host.to_owned(), None);
    }
    let mut parts = host.split('.');
    let service = parts.next().unwrap_or_default();
    (format!("service/{service}"), parts.next())
}

/// What a name on a command line, or in what is sent with it, may be made
/// of: never an option, nor the end of a text.
fn is_plain(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._:/".contains(c))
}

fn job(helper: &Helper, host: &str, port: u16, here: u16) -> Result<Job, WayFailure> {
    let plain = |name: &str, what: &str| {
        if is_plain(name) {
            Ok(())
        } else {
            Err(failed(format!("“{name}” isn’t {what}")))
        }
    };
    let option = |name: &str, value: &Option<Box<str>>| {
        value.as_ref().map(|value| format!("--{name}={value}"))
    };
    let mut args = vec![helper.program().to_owned()];
    let ready = match helper {
        Helper::Kubernetes { context, namespace } => {
            plain(host, "a service’s or a pod’s name")?;
            let (what, theirs) = in_cluster(host);
            let theirs = theirs.map(Into::into);
            args.extend(["port-forward".into(), "--address=127.0.0.1".into()]);
            args.extend(option("context", context));
            args.extend(option("namespace", namespace).or_else(|| option("namespace", &theirs)));
            args.extend([what, format!("{here}:{port}")]);
            "Forwarding from"
        }
        Helper::Ssm {
            instance,
            profile,
            region,
        } => {
            plain(instance, "an instance’s id")?;
            plain(host, "a host’s name")?;
            args.extend(["ssm".into(), "start-session".into()]);
            args.push(format!("--target={instance}"));
            args.push("--document-name=AWS-StartPortForwardingSessionToRemoteHost".into());
            args.push(format!(
                r#"--parameters={{"host":["{host}"],"portNumber":["{port}"],"localPortNumber":["{here}"]}}"#
            ));
            args.extend(option("profile", profile));
            args.extend(option("region", region));
            " opened for sessionId"
        }
        Helper::CloudSql { private } => {
            if !is_instance(host) {
                return Err(failed(format!(
                    "“{host}” isn’t an instance’s connection name: project:region:instance, as its page in Google Cloud says it"
                )));
            }
            args.extend(["--gcloud-auth".into(), "--address=127.0.0.1".into()]);
            args.push(format!("--port={here}"));
            args.extend(private.then(|| "--private-ip".to_owned()));
            args.push(host.to_owned());
            "ready for new connections"
        }
    };
    Ok(Job { args, ready })
}

/// One that runs, with its port open. It ends once this is dropped.
#[derive(Debug)]
pub struct Running {
    program: &'static str,
    port: u16,
    minding: JoinHandle<()>,
    complaint: watch::Receiver<Option<Complaint>>,
}

/// What went wrong once its port was open, in its own words: some find out
/// only as a connection is made.
#[derive(Debug)]
struct Complaint {
    at: Instant,
    line: Box<str>,
}

impl Drop for Running {
    fn drop(&mut self) {
        // The task holds the program's input, which is what keeps it.
        self.minding.abort();
    }
}

/// How a program that isn't here is installed, with Homebrew.
fn install(program: &str) -> &'static str {
    match program {
        "kubectl" => ": brew install kubectl",
        "aws" => ": brew install awscli",
        "session-manager-plugin" => {
            ", and aws needs it for this: brew install --cask session-manager-plugin"
        }
        "cloud-sql-proxy" => ": brew install cloud-sql-proxy",
        _ => "",
    }
}

fn missing(program: &str) -> WayFailure {
    WayFailure::new(
        ConnectProblem::HelperMissing,
        format!("{program} isn’t on this Mac{}", install(program)),
    )
}

impl Running {
    /// Where its port is: `localhost` is either to some of them.
    #[must_use]
    pub fn addresses(&self) -> [SocketAddr; 2] {
        [
            (Ipv4Addr::LOCALHOST, self.port).into(),
            (Ipv6Addr::LOCALHOST, self.port).into(),
        ]
    }

    /// Whether it ended by itself: the pod went, or its session ran out.
    #[must_use]
    pub fn ended(&self) -> bool {
        self.minding.is_finished()
    }

    /// What it says went wrong a moment ago, waiting a little for it: its
    /// words and the connection's end come by two ways.
    pub async fn complaint(&self) -> Option<WayFailure> {
        let mut told = self.complaint.clone();
        let of_now = |told: &Option<Complaint>| {
            told.as_ref()
                .is_some_and(|told| told.at.elapsed() < Duration::from_secs(10))
        };
        let told = tokio::time::timeout(Duration::from_millis(500), told.wait_for(of_now));
        let told = told.await.ok()?.ok()?;
        let line = &told.as_ref()?.line;
        Some(failed(format!("{}: {line}", self.program)))
    }

    /// Starts one and waits until its port is open.
    pub async fn start(helper: &Helper, host: &str, port: u16) -> Result<Self, WayFailure> {
        Self::start_in(helper, host, port, path(), PATIENCE).await
    }

    async fn start_in(
        helper: &Helper,
        host: &str,
        port: u16,
        path: OsString,
        patience: Duration,
    ) -> Result<Self, WayFailure> {
        let here = free_port().await?;
        let job = job(helper, host, port, here)?;
        let program = helper.program();
        if !is_there(program, &path) {
            return Err(missing(program));
        }
        if matches!(helper, Helper::Ssm { .. }) && !is_there("session-manager-plugin", &path) {
            return Err(missing("session-manager-plugin"));
        }
        let (child, mut lines) = spawn(&job, &path)
            .map_err(|error| failed(format!("{program} didn’t start: {error}")))?;
        match tokio::time::timeout(patience, opened(&mut lines, job.ready)).await {
            Ok(Ok(())) => {
                let (tell, complaint) = watch::channel(None);
                Ok(Self {
                    program,
                    port: here,
                    minding: tokio::spawn(mind(child, lines, tell)),
                    complaint,
                })
            }
            Ok(Err(said)) => Err(failed(if said.is_empty() {
                format!("{program} ended without a word")
            } else {
                format!("{program}: {said}")
            })),
            Err(_) => Err(failed(format!(
                "{program} didn’t open its port in {} seconds",
                patience.as_secs()
            ))),
        }
    }
}

/// A port nothing listens on. The program says itself that it opened it:
/// one taken meanwhile by another is never connected to.
async fn free_port() -> Result<u16, WayFailure> {
    let listening = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await;
    listening
        .and_then(|listening| listening.local_addr())
        .map(|address| address.port())
        .map_err(|error| failed(format!("no port is free on this Mac: {error}")))
}

#[cfg(unix)]
fn spawn(job: &Job, path: &OsString) -> std::io::Result<(Child, Lines<BufReader<ChildStdout>>)> {
    let mut child = Command::new("/bin/sh")
        .args(["-c", MINDER, "sequelizer"])
        .args(&job.args)
        .env("PATH", path)
        // The AWS command line would page what it says.
        .env("AWS_PAGER", "")
        .current_dir(Path::new("/"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let said = child
        .stdout
        .take()
        .ok_or_else(|| std::io::Error::other("nothing to read it from"))?;
    Ok((child, BufReader::new(said).lines()))
}

#[cfg(not(unix))]
fn spawn(_: &Job, _: &OsString) -> std::io::Result<(Child, Lines<BufReader<ChildStdout>>)> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "only for macOS and Linux",
    ))
}

/// What `program` answers, a line each: those `mark` begins, without it.
/// All else it says is only told where it fails, or answers nothing: they
/// come on one pipe.
pub(crate) async fn answers(
    args: Vec<String>,
    mark: &'static str,
    path: &OsString,
    patience: Duration,
) -> Result<Vec<Box<str>>, WayFailure> {
    let job = Job { args, ready: mark };
    let program = job.args.first().map_or("", |program| &**program);
    if !is_there(program, path) {
        return Err(missing(program));
    }
    let (mut child, mut lines) =
        spawn(&job, path).map_err(|error| failed(format!("{program} didn’t start: {error}")))?;
    let reading = async {
        let (mut found, mut last) = (Vec::new(), String::new());
        // What can't be read is taken for its end.
        while let Ok(Some(line)) = lines.next_line().await {
            match line.strip_prefix(mark) {
                Some(answer) => found.push(answer.into()),
                None if !line.trim().is_empty() => last = line,
                None => {}
            }
        }
        (
            child.wait().await.is_ok_and(|end| end.success()),
            found,
            last,
        )
    };
    match tokio::time::timeout(patience, reading).await {
        Ok((true, found, _)) => Ok(found),
        Ok((false, _, last)) if last.is_empty() => {
            Err(failed(format!("{program} ended without a word")))
        }
        Ok((false, _, last)) => Err(failed(format!("{program}: {}", in_short(&last)))),
        Err(_) => Err(failed(format!(
            "{program} didn’t answer in {} seconds",
            patience.as_secs()
        ))),
    }
}

/// Reads until it says that its port is open. When it ends first: the
/// last it said.
async fn opened(lines: &mut Lines<BufReader<ChildStdout>>, ready: &str) -> Result<(), String> {
    let mut last = String::new();
    // What can't be read is taken for its end.
    while let Ok(Some(line)) = lines.next_line().await {
        if line.contains(ready) {
            return Ok(());
        }
        let line = line.trim();
        if !line.is_empty() {
            line.clone_into(&mut last);
        }
    }
    Err(last)
}

/// Reads on, or it would stop at a full pipe, and holds its input until
/// it ends. What it says went wrong is told on, but for what follows from
/// it at once ("lost connection to pod").
async fn mind(
    child: Child,
    mut lines: Lines<BufReader<ChildStdout>>,
    tell: watch::Sender<Option<Complaint>>,
) {
    while let Ok(Some(line)) = lines.next_line().await {
        if !complains(&line) {
            continue;
        }
        let at = Instant::now();
        tell.send_if_modified(|told| {
            let follows = told
                .as_ref()
                .is_some_and(|told| at.duration_since(told.at) < Duration::from_secs(1));
            if !follows {
                let line = in_short(&line).into();
                *told = Some(Complaint { at, line });
            }
            !follows
        });
    }
    drop(child);
}

/// The end of a log's line that says what failed, after the time, the
/// place in its code and what was tried first; never a page of it.
fn in_short(line: &str) -> String {
    let what = line.rfind("failed to ").and_then(|at| line.get(at..));
    let what = what.unwrap_or(line).trim();
    let short: String = what.chars().take(200).collect();
    let cut = short.len() < what.len();
    if cut { short + "…" } else { short }
}

fn complains(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    ["error", "failed", "unable"]
        .iter()
        .any(|word| line.contains(word))
}

/// What each reaches: the program's own words, and where to.
type To = (Helper, Box<str>, u16);
/// One started, or being started: whoever asks meanwhile waits for it.
type Slot = OnceCell<Running>;

/// The programs that run, for all of an app's connections.
#[derive(Debug, Clone)]
pub struct Helpers(mpsc::Sender<(To, oneshot::Sender<Arc<Slot>>)>);

impl PartialEq for Helpers {
    fn eq(&self, other: &Self) -> bool {
        self.0.same_channel(&other.0)
    }
}

impl Eq for Helpers {}

impl Helpers {
    /// And the work that knows them, to be spawned: it ends once nobody
    /// can ask any more.
    pub fn new() -> (Self, impl Future<Output = ()> + Send + 'static) {
        let (ask, mut asked) = mpsc::channel::<(To, oneshot::Sender<Arc<Slot>>)>(16);
        let work = async move {
            let mut known: HashMap<To, Weak<Slot>> = HashMap::new();
            while let Some((to, reply)) = asked.recv().await {
                known.retain(|_, slot| slot.strong_count() > 0);
                let running = known
                    .get(&to)
                    .and_then(Weak::upgrade)
                    .filter(|slot| !slot.get().is_some_and(Running::ended));
                let slot = running.unwrap_or_else(|| {
                    let slot = Arc::new(Slot::new());
                    known.insert(to, Arc::downgrade(&slot));
                    slot
                });
                // Whoever asked may have given up.
                reply.send(slot).ok();
            }
        };
        (Self(ask), work)
    }

    async fn slot(&self, to: To) -> Option<Arc<Slot>> {
        let (reply, answer) = oneshot::channel();
        self.0.send((to, reply)).await.ok()?;
        answer.await.ok()
    }
}

/// One that runs, held by a connection.
#[derive(Debug, Clone)]
pub struct Held(Arc<Slot>);

impl Held {
    /// The one that reaches `host`: one of `among` if it runs already, or
    /// started now.
    pub async fn reach(
        among: Option<&Helpers>,
        helper: &Helper,
        host: &str,
        port: u16,
    ) -> Result<Self, WayFailure> {
        let known = match among {
            Some(helpers) => {
                // What they are told apart by is theirs to keep.
                helpers.slot((helper.clone(), host.into(), port)).await
            }
            None => None,
        };
        let slot = known.unwrap_or_default();
        slot.get_or_try_init(|| Running::start(helper, host, port))
            .await?;
        Ok(Self(slot))
    }

    /// See [`Running::complaint`].
    pub async fn complaint(&self) -> Option<WayFailure> {
        self.0.get()?.complaint().await
    }

    #[must_use]
    pub fn addresses(&self) -> Vec<SocketAddr> {
        let running = self.0.get();
        running.map_or_else(Vec::new, |running| running.addresses().to_vec())
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    fn kubernetes() -> Helper {
        Helper::Kubernetes {
            context: None,
            namespace: None,
        }
    }

    fn args(helper: &Helper, host: &str) -> String {
        job(helper, host, 5432, 9).map_or_else(|no| no.message.into(), |job| job.args.join(" "))
    }

    #[test]
    fn each_program_is_asked_in_its_own_words() {
        assert_eq!(
            args(&kubernetes(), "shop-db.prod.svc.cluster.local"),
            "kubectl port-forward --address=127.0.0.1 --namespace=prod service/shop-db 9:5432"
        );
        let own = Helper::Kubernetes {
            context: Some("eu".into()),
            namespace: Some("test".into()),
        };
        assert_eq!(
            args(&own, "pod/shop-db-0"),
            "kubectl port-forward --address=127.0.0.1 --context=eu --namespace=test pod/shop-db-0 9:5432"
        );
        let ssm = Helper::Ssm {
            instance: "i-0abc".into(),
            profile: Some("work".into()),
            region: None,
        };
        assert_eq!(
            args(&ssm, "db.eu"),
            r#"aws ssm start-session --target=i-0abc --document-name=AWS-StartPortForwardingSessionToRemoteHost --parameters={"host":["db.eu"],"portNumber":["5432"],"localPortNumber":["9"]} --profile=work"#
        );
        let sql = Helper::CloudSql { private: true };
        assert_eq!(
            args(&sql, "shop:europe-west1:main"),
            "cloud-sql-proxy --gcloud-auth --address=127.0.0.1 --port=9 --private-ip shop:europe-west1:main"
        );
    }

    #[test]
    fn a_name_is_never_taken_for_something_else() {
        let ssm = Helper::Ssm {
            instance: "i-0abc".into(),
            profile: None,
            region: None,
        };
        for (helper, host) in [
            (kubernetes(), "--kubeconfig=x"),
            (kubernetes(), "a b"),
            (ssm, r#"db"],"x":["y"#),
            (Helper::CloudSql { private: false }, "db.eu"),
            (Helper::CloudSql { private: false }, "--x:e-1:y"),
        ] {
            assert!(job(&helper, host, 1, 2).is_err(), "{host}");
        }
    }

    /// A folder with a `kubectl` of this script's in it, as a `PATH`.
    pub(crate) fn standing_in(name: &str, script: &str) -> std::io::Result<(PathBuf, OsString)> {
        let folder =
            std::env::temp_dir().join(format!("sequelizer-helper-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&folder)?;
        let program = folder.join("kubectl");
        std::fs::write(&program, format!("#!/bin/sh\n{script}\n"))?;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))?;
        let path = std::env::join_paths([&*folder, Path::new("/usr/bin"), Path::new("/bin")]);
        Ok((folder, path.map_err(std::io::Error::other)?))
    }

    async fn start(path: &OsString) -> Result<Running, WayFailure> {
        let patience = Duration::from_secs(5);
        Running::start_in(&kubernetes(), "db", 5432, path.clone(), patience).await
    }

    async fn soon(mut is_so: impl FnMut() -> bool) -> bool {
        for _ in 0..500 {
            if is_so() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    fn lives(process: &str) -> bool {
        let asked = std::process::Command::new("/bin/kill")
            .args(["-0", process.trim()])
            .stderr(Stdio::null())
            .status();
        asked.is_ok_and(|asked| asked.success())
    }

    #[tokio::test]
    async fn one_ends_with_whoever_used_it_and_what_it_started_too() {
        // As aws does: it starts another, and waits for it.
        let (folder, path) = standing_in(
            "ends",
            "sh -c 'echo $$ > \"$0/child\"; echo Forwarding from here; exec sleep 60' \"$(dirname \"$0\")\"",
        ).unwrap();
        let running = start(&path).await.unwrap();
        let child = std::fs::read_to_string(folder.join("child")).unwrap();
        assert!(lives(&child) && !running.ended());
        drop(running);
        assert!(soon(|| !lives(&child)).await, "left behind: {child}");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn one_that_ends_by_itself_is_known_to_have() {
        let (folder, path) = standing_in("itself", "echo Forwarding from here; sleep 0.1").unwrap();
        let running = start(&path).await.unwrap();
        assert!(soon(|| running.ended()).await);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_logs_line_is_said_from_what_failed() {
        let kubectl = r#"E1227 12:14:09.446260 29189 portforward.go:549] "An error occurred forwarding" err="error forwarding port 5999 to pod beb8: failed to execute portforward in network namespace: failed to connect to localhost:5999: connection refused""#;
        assert_eq!(
            in_short(kubectl),
            "failed to connect to localhost:5999: connection refused\""
        );
        assert_eq!(in_short(" error: no\n"), "error: no");
        assert_eq!(in_short(&"é".repeat(300)).chars().count(), 201);
    }

    #[tokio::test]
    async fn what_goes_wrong_later_is_told_and_not_what_follows_from_it() {
        let (folder, path) = standing_in(
            "later",
            "echo Forwarding from here; echo Handling connection; echo 'error forwarding port 5999: refused'; echo 'error: lost connection to pod'; sleep 60",
        )
        .unwrap();
        let running = start(&path).await.unwrap();
        let told = running.complaint().await.unwrap();
        assert_eq!(told.problem, ConnectProblem::HelperFailed);
        assert_eq!(
            &*told.message,
            "kubectl: error forwarding port 5999: refused"
        );
        std::fs::remove_dir_all(folder).unwrap();
        let (folder, path) = standing_in("well", "echo Forwarding from here; sleep 60").unwrap();
        let running = start(&path).await.unwrap();
        assert!(running.complaint().await.is_none());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn one_that_fails_says_what_it_said() {
        let (folder, path) = standing_in(
            "fails",
            "echo 'error: services \"db\" not found' >&2; exit 1",
        )
        .unwrap();
        let failure = start(&path).await.unwrap_err();
        assert_eq!(failure.problem, ConnectProblem::HelperFailed);
        assert_eq!(
            &*failure.message,
            "kubectl: error: services \"db\" not found"
        );
        std::fs::remove_dir_all(folder).unwrap();
        // Nothing of that name now.
        let failure = start(&path).await.unwrap_err();
        assert_eq!(failure.problem, ConnectProblem::HelperMissing);
    }

    #[tokio::test]
    async fn those_that_need_the_same_share_one() {
        let (helpers, work) = Helpers::new();
        let work = tokio::spawn(work);
        let to = |host: &str| (kubernetes(), Box::from(host), 1);
        let first = helpers.slot(to("a")).await.unwrap();
        let again = helpers.slot(to("a")).await.unwrap();
        let other = helpers.slot(to("b")).await.unwrap();
        assert!(Arc::ptr_eq(&first, &again) && !Arc::ptr_eq(&first, &other));
        // One that ended isn't given out again.
        let (folder, path) = standing_in("share", "echo Forwarding from here").unwrap();
        first.get_or_try_init(|| start(&path)).await.unwrap();
        assert!(soon(|| first.get().unwrap().ended()).await);
        let anew = helpers.slot(to("a")).await.unwrap();
        assert!(!Arc::ptr_eq(&first, &anew));
        drop(helpers);
        work.await.unwrap();
        std::fs::remove_dir_all(folder).unwrap();
    }
}
