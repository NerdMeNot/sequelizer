//! Signing in to the store a lake's or a `DuckDB` database's files are in:
//! with the key kept for it, or as whoever a named AWS profile or `az
//! login` says, asked for again before it runs out. Nothing of the
//! person's AWS or Azure is read unless they picked it.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use aws_config::meta::region::ProvideRegion as _;
use aws_config::profile::{ProfileFileCredentialsProvider, ProfileFileRegionProvider};
use aws_config::provider_config::ProviderConfig;
use aws_config::sts::AssumeRoleProvider;
use aws_config::{BehaviorVersion, Region};
use aws_credential_types::provider::ProvideCredentials;
use aws_credential_types::provider::error::CredentialsError;
use aws_runtime::env_config::file::EnvConfigFiles;
use sequelizer_engine::storage::{
    ObjectStore, SignIn, StoreKeys, StoreOptions, secret_and_session,
};
use sequelizer_lake::{Keys, Storage};
use tokio::runtime::Handle;
use tokio::sync::oneshot;

use super::Error;

/// What is asked for again this long before it runs out: a read that has
/// begun then has the time to end.
const BEFORE: Duration = Duration::from_mins(5);

/// How soon it is asked for again, where that failed or gave what is about
/// to run out too.
const AGAIN: Duration = Duration::from_secs(20);

/// What `az` gives lasts about an hour; for one that doesn't say.
const AZURE_LASTS: Duration = Duration::from_mins(30);

/// Azure's name for its stores of files, whichever account's.
const AZURE_STORAGE: &str = "https://storage.azure.com/";

/// Signed in to a store.
pub(crate) struct SignedIn {
    to: Arc<StoreKeys>,
    pass: Pass,
    /// Where signing in again runs.
    io: Handle,
    /// When it last signed in again, or tried to.
    asked: Option<SystemTime>,
    /// Why it couldn't.
    failed: Option<Box<str>>,
}

/// What lets one in.
pub(super) struct Pass {
    pub(super) id: Box<str>,
    pub(super) secret: Box<str>,
    pub(super) session: Option<Box<str>>,
    pub(super) region: Option<Box<str>>,
    /// When it runs out, for one that does.
    until: Option<SystemTime>,
}

impl SignedIn {
    /// On the IO thread; `kept` is the secret kept for it, for the ways in
    /// that have one.
    pub(super) async fn new(to: &Arc<StoreKeys>, kept: Option<&str>) -> Result<Self, Error> {
        Ok(Self {
            pass: pass(to, kept).await?,
            to: Arc::clone(to),
            io: Handle::current(),
            asked: None,
            failed: None,
        })
    }

    pub(crate) fn keys(&self) -> Keys<'_> {
        Keys {
            to: &self.to,
            id: &self.pass.id,
            secret: &self.pass.secret,
            session: self.pass.session.as_deref(),
            region: self.pass.region.as_deref(),
        }
    }

    /// Signs in again if what it has is about to run out, and gives it to
    /// `renew`. Waits for it: called on a lake's own thread.
    pub(crate) fn freshen(&mut self, renew: impl FnOnce(&Keys<'_>) -> Result<(), Error>) {
        let now = SystemTime::now();
        if !is_due(self.pass.until, self.asked, now) {
            return;
        }
        self.asked = Some(now);
        let (reply, answer) = oneshot::channel();
        // A pointer copy, for the IO thread.
        let to = Arc::clone(&self.to);
        self.io.spawn(async move {
            // The lake may have closed meanwhile.
            reply.send(pass(&to, None).await).ok();
        });
        // No answer: the app is quitting.
        let Ok(answer) = answer.blocking_recv() else {
            return;
        };
        let renewed = answer.and_then(|pass| {
            self.pass = pass;
            renew(&self.keys())
        });
        self.failed = renewed.err().map(|error| error.to_string().into());
    }

    /// Why something failed: that it couldn't sign in again, where that is
    /// what the store will have turned down.
    pub(crate) fn explain(&self, error: Error) -> Error {
        match &self.failed {
            Some(why) if is_turned_down(&error.to_string()) => Error::here(why),
            _ => error,
        }
    }
}

/// As the driver takes it.
pub(crate) fn storage(signed: Option<&SignedIn>) -> Storage<'_> {
    signed.map_or(Storage::Plain, |signed| Storage::Keys(signed.keys()))
}

fn is_due(until: Option<SystemTime>, asked: Option<SystemTime>, now: SystemTime) -> bool {
    until.is_some_and(|until| until.duration_since(now).unwrap_or_default() < BEFORE)
        && asked.is_none_or(|at| now.duration_since(at).is_ok_and(|ago| ago > AGAIN))
}

/// Stores answer 400 to a token that ran out, 401 or 403 to one they
/// don't take.
fn is_turned_down(said: &str) -> bool {
    ["400", "401", "403", "Expired", "expired"]
        .iter()
        .any(|sign| said.contains(sign))
}

async fn pass(to: &StoreKeys, kept: Option<&str>) -> Result<Pass, Error> {
    // Each copied: a pass is replaced whole.
    let plain = |secret: &str, session: Option<&str>| Pass {
        id: to.id.clone(),
        secret: secret.into(),
        session: session.map(Box::from),
        region: to.region.clone(),
        until: None,
    };
    match to.way {
        // On the heap: what asks Amazon is large, and seldom used.
        SignIn::Profile => Box::pin(of_profile(to, EnvConfigFiles::default())).await,
        SignIn::AzureLogin => {
            let tenant = to.more.tenant.clone();
            let asked =
                tokio::task::spawn_blocking(move || azure_token(AZURE_STORAGE, tenant.as_deref()));
            let (token, until) = asked.await.map_err(|_| super::gone())??;
            Ok(Pass {
                until: Some(until),
                ..plain(&token, None)
            })
        }
        SignIn::Key => {
            let (secret, session) = secret_and_session(kept.unwrap_or_default());
            Ok(plain(secret, session))
        }
        SignIn::Token | SignIn::ConnectionString | SignIn::Principal | SignIn::Anyone => {
            Ok(plain(kept.unwrap_or_default(), None))
        }
    }
}

/// What the AWS profile `name` gives, for a database in `region` or the
/// profile's own.
pub(super) async fn profile(name: &str, region: Option<&str>) -> Result<Pass, Error> {
    let to = StoreKeys {
        store: ObjectStore::S3,
        way: SignIn::Profile,
        id: name.into(),
        region: region.map(Box::from),
        endpoint: None,
        more: StoreOptions::default(),
    };
    of_profile(&to, EnvConfigFiles::default()).await
}

/// Why the AWS profile `name` can't sign in, and what puts it right;
/// `None` where it can.
pub(crate) async fn unsigned(name: &str, region: &str) -> Option<String> {
    let tried = profile(name, Some(region)).await;
    tried.err().map(|error| error.to_string())
}

/// What an AWS profile gives: its own keys, those its single sign-on or
/// another program hands out, or a role's.
///
/// `files` are the person's own, or a test's.
async fn of_profile(to: &StoreKeys, files: EnvConfigFiles) -> Result<Pass, Error> {
    let name = &*to.id;
    let region = if let Some(region) = &to.region {
        Some(Region::new(region.to_string()))
    } else {
        ProfileFileRegionProvider::builder()
            .profile_files(files.clone())
            .profile_name(name)
            .build()
            .region()
            .await
    };
    // Any region answers who one is.
    let asks = region
        .clone()
        .unwrap_or_else(|| Region::from_static("us-east-1"));
    let config = ProviderConfig::without_region()
        .with_behavior_version(Some(BehaviorVersion::latest()))
        .with_region(Some(asks.clone()));
    let profile = ProfileFileCredentialsProvider::builder()
        .configure(&config)
        .profile_files(files.clone())
        .profile_name(name)
        .build();
    let given = match &to.more.role {
        None => profile.provide_credentials().await,
        Some(role) => {
            let ask = AssumeRoleProvider::builder(&**role).session_name("sequelizer");
            let ask = match &to.more.external_id {
                Some(id) => ask.external_id(&**id),
                None => ask,
            };
            let from = aws_config::defaults(BehaviorVersion::latest())
                .profile_files(files)
                .profile_name(name)
                .region(asks)
                .no_credentials()
                .load()
                .await;
            let role = ask.configure(&from).build_from_provider(profile).await;
            role.provide_credentials().await
        }
    };
    let given =
        given.map_err(|error| Error::here(refused(name, to.more.role.as_deref(), &error)))?;
    Ok(Pass {
        id: given.access_key_id().into(),
        secret: given.secret_access_key().into(),
        session: given.session_token().map(Box::from),
        region: region.map(|region| region.as_ref().into()),
        until: given.expiry(),
    })
}

/// Why a profile gave nothing, and what puts it right.
fn refused(name: &str, role: Option<&str>, error: &CredentialsError) -> String {
    // What it is about is often said only by what caused it.
    let said = std::iter::successors(Some(error as &dyn std::error::Error), |error| {
        error.source()
    })
    .map(ToString::to_string)
    .collect::<Vec<_>>();
    let has = |words: &[&str]| {
        said.iter()
            .any(|said| words.iter().any(|word| said.contains(word)))
    };
    if has(&["was not defined", "not find profile"])
        || matches!(error, CredentialsError::CredentialsNotLoaded(_))
    {
        return format!(
            "There’s no AWS profile called “{name}” with a way to sign in, in ~/.aws/config or ~/.aws/credentials. Check its name with: aws configure list-profiles"
        );
    }
    if has(&["SSO", "sso", "token is expired", "token has expired"]) {
        return format!(
            "The sign-in of the AWS profile “{name}” has run out. In a terminal, run: aws sso login --profile {name}"
        );
    }
    let last = said.last().map_or("", |said| said.as_str());
    match role {
        Some(role) => format!("AWS didn’t let the profile “{name}” take on {role}: {last}"),
        None => format!("The AWS profile “{name}” couldn’t sign in: {last}"),
    }
}

/// Where Homebrew and the clouds' installers put their command lines: an
/// app opened from the Finder isn't told.
const THEY_ARE_IN: &str = "/opt/homebrew/bin:/usr/local/bin:/opt/homebrew/share/google-cloud-sdk/bin:/usr/local/share/google-cloud-sdk/bin";

/// How long a cloud's command line is given: it asks a server, and one
/// that waits for something else would wait for ever.
const COMMAND_LINE: Duration = Duration::from_secs(45);

/// What a cloud's command line, `program`, says. Waits for it.
pub(super) fn told(program: &str, asked: &[&str]) -> std::io::Result<std::process::Output> {
    let path = std::env::var("PATH").unwrap_or_default();
    let mut command = std::process::Command::new(program);
    command
        .env("PATH", format!("{path}:{THEY_ARE_IN}"))
        .args(asked);
    output_within(command, COMMAND_LINE)
}

/// What `command` says, or that it took longer than `limit`, once ended.
fn output_within(
    mut command: std::process::Command,
    limit: Duration,
) -> std::io::Result<std::process::Output> {
    use std::process::Stdio;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let started = Instant::now();
    // What it says is a token or a line or two, which a pipe holds.
    while child.try_wait()?.is_none() {
        if started.elapsed() > limit {
            child.kill()?;
            child.wait()?;
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("it said nothing for {} seconds", limit.as_secs()),
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    child.wait_with_output()
}

/// A token for Azure's `resource` from `az login`, and when it runs out.
/// Waits for it.
pub(super) fn azure_token(
    resource: &str,
    tenant: Option<&str>,
) -> Result<(Box<str>, SystemTime), Error> {
    let asked = [
        "account",
        "get-access-token",
        "--resource",
        resource,
        "--query",
        "[accessToken,expires_on]",
        "--output",
        "tsv",
    ];
    let of_tenant = tenant.iter().flat_map(|tenant| ["--tenant", *tenant]);
    let asked: Vec<&str> = asked.into_iter().chain(of_tenant).collect();
    let ran = told("az", &asked).map_err(|error| {
        Error::here(if error.kind() == std::io::ErrorKind::NotFound {
            "Azure’s command line, az, isn’t on this Mac. Install it, or sign in another way."
                .to_owned()
        } else {
            format!("Azure’s command line, az, didn’t run: {error}")
        })
    })?;
    if !ran.status.success() {
        let said = String::from_utf8_lossy(&ran.stderr);
        return Err(Error::here(az_refused(&said)));
    }
    read_token(&String::from_utf8_lossy(&ran.stdout), SystemTime::now())
        .ok_or_else(|| Error::here("Azure’s command line, az, gave no token."))
}

fn az_refused(said: &str) -> String {
    if said.contains("az login") {
        return "Nobody is signed in to Azure on this Mac. In a terminal, run: az login".to_owned();
    }
    let first = said.lines().find(|line| !line.trim().is_empty());
    format!(
        "Azure’s command line, az, gave no token: {}",
        first.unwrap_or("it didn’t say why")
    )
}

/// The token and the second it runs out, as `az` prints the two.
fn read_token(printed: &str, now: SystemTime) -> Option<(Box<str>, SystemTime)> {
    let mut words = printed.split_whitespace();
    let token = words.next()?;
    let until = words
        .next()
        .and_then(|at| at.parse().ok())
        .and_then(|at| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(at)));
    Some((token.into(), until.unwrap_or(now + AZURE_LASTS)))
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};

    use aws_runtime::env_config::file::EnvConfigFileKind;

    use super::*;

    fn profile(name: &str) -> StoreKeys {
        StoreKeys {
            store: ObjectStore::S3,
            way: SignIn::Profile,
            id: name.into(),
            region: None,
            endpoint: None,
            more: StoreOptions::default(),
        }
    }

    /// Signs in with profiles made up here: nobody's own are read.
    fn signs_in(to: &StoreKeys, config: &str) -> Result<Pass, String> {
        let files = EnvConfigFiles::builder()
            .with_contents(EnvConfigFileKind::Config, config)
            .build();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(of_profile(to, files))
            .map_err(|error| error.to_string())
    }

    #[test]
    fn a_profiles_own_keys_and_region_are_used() {
        let config = "[profile work]\naws_access_key_id = AKIA\naws_secret_access_key = s\nregion = eu-west-1\n";
        let pass = signs_in(&profile("work"), config).unwrap();
        assert_eq!((&*pass.id, &*pass.secret), ("AKIA", "s"));
        assert_eq!(pass.region.as_deref(), Some("eu-west-1"));
        assert_eq!((pass.session, pass.until), (None, None));
        let elsewhere = StoreKeys {
            region: Some("us-west-2".into()),
            ..profile("work")
        };
        let pass = signs_in(&elsewhere, config).unwrap();
        assert_eq!(pass.region.as_deref(), Some("us-west-2"));
    }

    #[test]
    fn keys_another_program_hands_out_say_when_they_run_out() {
        let config = "[profile made]\ncredential_process = echo '{\"Version\":1,\"AccessKeyId\":\"ASIA\",\"SecretAccessKey\":\"s\",\"SessionToken\":\"t\",\"Expiration\":\"2001-09-09T01:46:40Z\"}'\n";
        let pass = signs_in(&profile("made"), config).unwrap();
        assert_eq!(pass.session.as_deref(), Some("t"));
        let until = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        assert_eq!(pass.until, Some(until));
        assert!(is_due(pass.until, None, SystemTime::now()));
    }

    #[test]
    fn a_role_is_taken_on_with_the_profiles_keys() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let amazon = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut asked = String::new();
            let mut heard = [0; 4096];
            while !asked.contains("RoleArn") {
                let read = socket.read(&mut heard).unwrap();
                asked.push_str(&String::from_utf8_lossy(&heard[..read]));
            }
            let body = "<AssumeRoleResponse xmlns=\"https://sts.amazonaws.com/doc/2011-06-15/\"><AssumeRoleResult><Credentials><AccessKeyId>ASIAROLE</AccessKeyId><SecretAccessKey>rs</SecretAccessKey><SessionToken>rt</SessionToken><Expiration>2100-01-01T00:00:00Z</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>";
            write!(
                socket,
                "HTTP/1.1 200 OK\r\ncontent-type: text/xml\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            asked
        });
        let config = format!(
            "[profile work]\naws_access_key_id = AKIA\naws_secret_access_key = s\nregion = eu-west-1\nendpoint_url = http://127.0.0.1:{port}\n"
        );
        let to = StoreKeys {
            more: StoreOptions {
                role: Some("arn:aws:iam::1:role/reader".into()),
                external_id: Some("told".into()),
                ..StoreOptions::default()
            },
            ..profile("work")
        };
        let pass = signs_in(&to, &config).unwrap();
        assert_eq!(
            (&*pass.id, pass.session.as_deref()),
            ("ASIAROLE", Some("rt"))
        );
        assert!(!is_due(pass.until, None, SystemTime::now()));
        let asked = amazon.join().unwrap();
        assert!(asked.contains("Credential=AKIA/"), "{asked}");
        assert!(asked.contains("ExternalId=told"), "{asked}");
    }

    #[test]
    fn a_profile_that_gives_nothing_says_what_to_do() {
        let missing = signs_in(&profile("nope"), "[profile work]\nregion = x\n").err();
        assert!(missing.unwrap().contains("aws configure list-profiles"));
        // Its single sign-on was never made here, so none is kept.
        let config = "[profile sso]\nsso_session = made-up-for-a-test\nsso_account_id = 1\nsso_role_name = r\nregion = eu-west-1\n[sso-session made-up-for-a-test]\nsso_region = eu-west-1\nsso_start_url = https://made-up.invalid/start\n";
        let ran_out = signs_in(&profile("sso"), config).err().unwrap();
        assert!(ran_out.contains("aws sso login --profile sso"), "{ran_out}");
    }

    #[test]
    fn a_command_line_that_never_ends_is_not_waited_for() {
        let mut quick = std::process::Command::new("/bin/echo");
        quick.arg("abc");
        let said = output_within(quick, Duration::from_secs(20)).unwrap();
        assert_eq!(said.stdout, b"abc\n");
        let mut stuck = std::process::Command::new("/bin/sleep");
        stuck.arg("30");
        let error = output_within(stuck, Duration::from_millis(100)).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn what_az_prints_is_read_and_what_it_refuses_is_said() {
        let now = SystemTime::UNIX_EPOCH;
        let (token, until) = read_token("abc\t1000000000\n", now).unwrap();
        assert_eq!(&*token, "abc");
        assert_eq!(until, now + Duration::from_secs(1_000_000_000));
        // Older ones don't say.
        assert_eq!(read_token("abc\nNone\n", now).unwrap().1, now + AZURE_LASTS);
        assert!(read_token("\n", now).is_none());
        assert!(
            az_refused("ERROR: Please run 'az login' to setup account.").contains("run: az login")
        );
        assert!(az_refused("\nERROR: no network\nmore").ends_with("ERROR: no network"));
    }

    #[test]
    fn only_a_store_that_turned_it_down_is_explained_by_the_sign_in() {
        assert!(is_turned_down("HTTP Error: 400 (Bad Request)"));
        assert!(is_turned_down("The provided token has expired."));
        assert!(!is_turned_down("Table with name x does not exist"));
    }

    #[test]
    fn it_is_asked_for_again_before_it_runs_out_and_not_at_every_step() {
        let now = SystemTime::now();
        let soon = Some(now + Duration::from_mins(1));
        assert!(is_due(soon, None, now));
        assert!(!is_due(soon, Some(now), now + Duration::from_secs(1)));
        assert!(is_due(soon, Some(now), now + Duration::from_secs(30)));
        assert!(!is_due(Some(now + Duration::from_hours(1)), None, now));
        assert!(!is_due(None, None, now));
    }
}
