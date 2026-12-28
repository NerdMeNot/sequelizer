//! A password a cloud vouches for, made as each connection opens: signed
//! here for a database at Amazon's, or given by the cloud's own command
//! line. Nothing of the person's AWS, Azure or Google is read unless they
//! picked it, and nothing of it is kept.

use std::time::SystemTime;

use sequelizer_engine::cloud::{CloudLogin, region_of};
use sequelizer_net::rds::{self, Signer};

use super::{Error, storage};
use crate::units;

/// Azure's name for its databases, whichever engine's.
const AZURE_DATABASES: &str = "https://ossrdbms-aad.database.windows.net";

/// The password for `user` at `host:port`, good for a few minutes. On the
/// IO thread.
pub(super) async fn password(
    login: &CloudLogin,
    (host, port): (&str, u16),
    user: &str,
) -> Result<Box<str>, Error> {
    match login {
        CloudLogin::Aws { profile, region } => {
            let region = region.as_deref().or_else(|| region_of(host));
            // On the heap: what asks Amazon is large, and seldom used.
            let pass = Box::pin(storage::profile(profile, region)).await?;
            let region = pass.region.as_deref().ok_or_else(|| {
                Error::here(format!(
                    "Which AWS region is {host} in? Neither its address nor the profile “{profile}” says: fill it in."
                ))
            })?;
            let signer = Signer {
                id: &pass.id,
                secret: &pass.secret,
                session: pass.session.as_deref(),
                region,
            };
            rds::password((host, port), user, &signer, &stamp(SystemTime::now()))
                .map(Into::into)
                .ok_or_else(|| Error::here("This build can’t sign in with AWS."))
        }
        CloudLogin::Azure { tenant } => {
            let tenant = tenant.clone(); // for the thread that waits for `az`
            let asked = tokio::task::spawn_blocking(move || {
                storage::azure_token(AZURE_DATABASES, tenant.as_deref())
            });
            let (token, _) = asked.await.map_err(|_| super::gone())??;
            Ok(token)
        }
        CloudLogin::Google => {
            let asked = tokio::task::spawn_blocking(google_token);
            asked.await.map_err(|_| super::gone())?
        }
    }
}

/// `at` as Amazon writes it: `20130524T000000Z`.
fn stamp(at: SystemTime) -> String {
    let since = at.duration_since(SystemTime::UNIX_EPOCH);
    let seconds = since.unwrap_or_default().as_secs();
    let (days, of_day) = (seconds / 86_400, seconds % 86_400);
    let (year, month, day) = units::civil(i64::try_from(days).unwrap_or_default());
    let (hour, minute, second) = (of_day / 3_600, of_day / 60 % 60, of_day % 60);
    format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z")
}

/// A token for Cloud SQL from `gcloud auth login`.
fn google_token() -> Result<Box<str>, Error> {
    google(
        &["sql", "generate-login-token", "--quiet"],
        "Install it, or sign in with a password.",
    )
}

/// A token for Google Cloud itself, good for about an hour: what Vertex AI
/// is asked with. Waits for `gcloud`.
pub(crate) fn google_access() -> Result<Box<str>, Error> {
    google(
        &["auth", "print-access-token", "--quiet"],
        "Install it from cloud.google.com/sdk, then run in a terminal: gcloud auth login",
    )
}

/// The token `gcloud` gives when `asked`; `without` is what to do where it
/// isn't installed.
fn google(asked: &[&str], without: &str) -> Result<Box<str>, Error> {
    let ran = storage::told("gcloud", asked).map_err(|error| {
        Error::here(if error.kind() == std::io::ErrorKind::NotFound {
            format!("Google’s command line, gcloud, isn’t on this Mac. {without}")
        } else {
            format!("Google’s command line, gcloud, didn’t run: {error}")
        })
    })?;
    let said = String::from_utf8_lossy(&ran.stdout);
    match said.split_whitespace().next() {
        Some(token) if ran.status.success() => Ok(token.into()),
        _ => Err(Error::here(google_refused(&String::from_utf8_lossy(
            &ran.stderr,
        )))),
    }
}

fn google_refused(said: &str) -> String {
    if said.contains("gcloud auth login") {
        return "Nobody is signed in to Google Cloud on this Mac. In a terminal, run: gcloud auth login"
            .to_owned();
    }
    let first = said.lines().find(|line| !line.trim().is_empty());
    format!(
        "Google’s command line, gcloud, gave no token: {}",
        first.unwrap_or("it didn’t say why")
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_time_is_written_as_amazon_reads_it() {
        let at = |seconds| stamp(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds));
        assert_eq!(at(1_369_353_600), "20130524T000000Z");
        assert_eq!(at(1_000_000_000), "20010909T014640Z");
    }

    #[test]
    fn what_gcloud_refuses_is_said_with_what_to_do() {
        let out = "ERROR: (gcloud.sql) You do not currently have an active account selected.\nPlease run:\n\n  $ gcloud auth login\n";
        assert!(google_refused(out).ends_with("run: gcloud auth login"));
        assert!(google_refused("\nERROR: no network\nmore").ends_with("ERROR: no network"));
    }
}
