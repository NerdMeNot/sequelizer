//! What GitHub says is out, and bringing it here.

use std::fmt;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use reqwest::{Client, Response};
use sequelizer_engine::json::{self, Value};

use crate::{Error, Result};

/// Where the releases are listed: the newest ones are first.
const LISTED: &str = "https://api.github.com/repos/NerdMeNot/sequelizer/releases?per_page=20";
/// Where a release's files and page are. Nothing else is offered.
const OURS: &str = "https://github.com/NerdMeNot/sequelizer/releases/";
/// The list is a few pages of text; more than this isn't it.
const LIST_MOST: usize = 4 << 20;
/// How long a server may take to be reached, and to say something more.
const PATIENCE: Duration = Duration::from_secs(15);

/// A version as the releases are numbered: `0.1.2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u32, u32, u32);

impl FromStr for Version {
    type Err = ();

    fn from_str(text: &str) -> std::result::Result<Self, ()> {
        let mut parts = text.split('.').map(|part| {
            // `parse` would take a sign too.
            let digits = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
            digits.then(|| part.parse().ok()).flatten()
        });
        let mut next = || parts.next().flatten().ok_or(());
        let version = Self(next()?, next()?, next()?);
        parts.next().map_or(Ok(version), |_| Err(()))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// A version that is out, for this kind of Mac.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// The page that says what is in it.
    pub page: Box<str>,
    /// How many bytes the image is.
    pub size: u64,
    image: Box<str>,
}

fn unreachable(error: &reqwest::Error) -> Error {
    let why = if error.is_timeout() {
        "it took too long to answer"
    } else if error.is_connect() {
        "is this Mac online?"
    } else {
        "the connection was lost"
    };
    Error::Unreachable(why.into())
}

fn client() -> Result<Client> {
    Client::builder()
        // GitHub refuses who doesn't say what is asking.
        .user_agent("Sequelizer")
        .connect_timeout(PATIENCE)
        .read_timeout(PATIENCE)
        .build()
        .map_err(|error| unreachable(&error))
}

fn answered(response: Response) -> Result<Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    Err(Error::Unreachable(match status.as_u16() {
        403 | 429 => "it was asked too often from this network. Try again in an hour".into(),
        code => format!("it answered {code}").into(),
    }))
}

/// The newest release after `now`, if there is one.
pub async fn newest(now: Version) -> Result<Option<Release>> {
    let mut answer = client()?
        .get(LISTED)
        .send()
        .await
        .map_err(|error| unreachable(&error))
        .and_then(answered)?;
    let mut said = Vec::new();
    while let Some(more) = answer.chunk().await.map_err(|error| unreachable(&error))? {
        if said.len() + more.len() > LIST_MOST {
            return Err(Error::Garbled("it is too long".into()));
        }
        said.extend_from_slice(&more);
    }
    let said = String::from_utf8(said).map_err(|_| Error::Garbled("it isn’t text".into()))?;
    let listed = json::read(&said).ok_or_else(|| Error::Garbled("it isn’t JSON".into()))?;
    if !matches!(listed, Value::List(_)) {
        return Err(Error::Garbled("there is no list in it".into()));
    }
    Ok(newest_in(&listed, now, std::env::consts::ARCH))
}

/// What a Mac's processor is called in an image's name.
fn mac(arch: &str) -> &str {
    if arch == "aarch64" { "arm64" } else { arch }
}

/// The newest in `listed` after `now` with an image for `arch`. Early
/// versions are offered only to those who run one.
fn newest_in(listed: &Value, now: Version, arch: &str) -> Option<Release> {
    let is = |release: &Value, what: &str| release.get(what).and_then(Value::text) == Some("true");
    let numbered = |release: &Value| {
        let tag = release.get("tag_name")?.text()?;
        tag.strip_prefix('v')?.parse::<Version>().ok()
    };
    let finished = listed
        .list()
        .iter()
        .any(|release| numbered(release) == Some(now) && !is(release, "prerelease"));
    listed
        .list()
        .iter()
        .filter(|release| !is(release, "draft") && (!finished || !is(release, "prerelease")))
        .filter_map(|release| {
            let version = numbered(release).filter(|version| *version > now)?;
            let name = format!("Sequelizer-{version}-{}.dmg", mac(arch));
            let image = release
                .get("assets")?
                .list()
                .iter()
                .find(|asset| asset.get("name").and_then(Value::text) == Some(name.as_str()))?;
            let ours = |value: &Value, what: &str| {
                let address = value.get(what)?.text()?;
                address.starts_with(OURS).then(|| address.into())
            };
            Some(Release {
                version,
                page: ours(release, "html_url")?,
                size: image.get("size")?.text()?.parse().ok()?,
                image: ours(image, "browser_download_url")?,
            })
        })
        .max_by_key(|release| release.version)
}

impl Release {
    /// Brings the image into `folder`, saying how many bytes are here as
    /// they come. Dropped part-way, it stops.
    pub async fn download(&self, folder: &Path, told: impl Fn(u64)) -> Result<PathBuf> {
        let mut answer = client()?
            .get(&*self.image)
            .send()
            .await
            .map_err(|error| unreachable(&error))
            .and_then(answered)?;
        let path = folder.join("Sequelizer.dmg");
        let gone = || Error::Unkept(std::io::Error::other("the thread that writes ended"));
        // Copied: the thread that opens the file has its own.
        let to = path.clone();
        let mut file = tokio::task::spawn_blocking(move || std::fs::File::create(to))
            .await
            .map_err(|_| gone())?
            .map_err(Error::Unkept)?;
        let mut here = 0;
        while let Some(more) = answer.chunk().await.map_err(|error| unreachable(&error))? {
            here += u64::try_from(more.len()).unwrap_or(u64::MAX);
            if here > self.size {
                return Err(Error::NotOurs);
            }
            file = tokio::task::spawn_blocking(move || file.write_all(&more).map(|()| file))
                .await
                .map_err(|_| gone())?
                .map_err(Error::Unkept)?;
            told(here);
        }
        if here < self.size {
            return Err(Error::Short);
        }
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;

    fn version(text: &str) -> Version {
        text.parse().unwrap()
    }

    /// A release as GitHub lists it.
    fn listed(tag: &str, early: bool, draft: bool, arch: &str) -> String {
        let number = tag.trim_start_matches('v');
        format!(
            r#"{{"tag_name":"{tag}","prerelease":{early},"draft":{draft},
                "html_url":"{OURS}tag/{tag}","assets":[
                {{"name":"Sequelizer-{number}-{arch}.dmg.sha256","size":93,"browser_download_url":"{OURS}download/{tag}/x"}},
                {{"name":"Sequelizer-{number}-{arch}.dmg","size":40871523,"browser_download_url":"{OURS}download/{tag}/y.dmg"}}]}}"#
        )
    }

    fn offered(all: &[String], now: &str) -> Option<String> {
        let all = json::read(&format!("[{}]", all.join(","))).unwrap();
        newest_in(&all, version(now), "aarch64").map(|release| release.version.to_string())
    }

    #[test]
    fn versions_are_numbers_in_order_not_words() {
        assert!(version("0.1.10") > version("0.1.9"));
        assert!(version("1.0.0") > version("0.99.99"));
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "+1.2.3",
            "1..3",
            "1.2.3-rc1",
        ] {
            assert!(bad.parse::<Version>().is_err(), "{bad}");
        }
    }

    #[test]
    fn the_newest_for_this_mac_is_offered_wherever_it_is_listed() {
        let all = [
            listed("v0.1.2", true, false, "arm64"),
            listed("v0.1.10", true, false, "arm64"),
            listed("v0.1.1", true, false, "arm64"),
            listed("v0.2.0", true, true, "arm64"),
            listed("v0.3.0", true, false, "x86_64"),
            listed("nightly", true, false, "arm64"),
        ];
        assert_eq!(offered(&all, "0.1.1").as_deref(), Some("0.1.10"));
        assert_eq!(offered(&all, "0.1.10"), None);
        // A build of the next one, before it is out.
        assert_eq!(offered(&all, "0.4.0"), None);
    }

    #[test]
    fn an_early_version_is_offered_only_to_who_runs_one() {
        let all = [
            listed("v1.1.0", true, false, "arm64"),
            listed("v1.0.1", false, false, "arm64"),
            listed("v1.0.0", false, false, "arm64"),
            listed("v0.9.0", true, false, "arm64"),
        ];
        assert_eq!(offered(&all, "1.0.0").as_deref(), Some("1.0.1"));
        assert_eq!(offered(&all, "0.9.0").as_deref(), Some("1.1.0"));
    }

    #[test]
    fn a_file_from_anywhere_else_is_never_offered() {
        let elsewhere = listed("v0.1.2", true, false, "arm64").replace(
            "https://github.com/NerdMeNot/",
            "https://github.com/Another/",
        );
        assert_eq!(offered(&[elsewhere], "0.1.1"), None);
        for bad in [
            "[]",
            "[1]",
            "[{}]",
            r#"[{"tag_name":7}]"#,
            r#"[{"tag_name":"v9.9.9"}]"#,
        ] {
            let bad = json::read(bad).unwrap();
            assert_eq!(newest_in(&bad, version("0.1.1"), "aarch64"), None);
        }
    }

    /// One answer over HTTP, of `body`, said to be `length` bytes long.
    async fn served(body: &'static [u8], length: usize) -> String {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = server.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = server.accept().await.unwrap();
            let mut asked = [0; 1024];
            assert!(socket.read(&mut asked).await.unwrap() > 0);
            let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {length}\r\n\r\n");
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(body).await.unwrap();
        });
        format!("http://{at}/x.dmg")
    }

    #[tokio::test]
    async fn a_download_is_whole_or_refused() {
        let folder = std::env::temp_dir().join(format!("sequelizer-get-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let of = |image: String, size| Release {
            version: version("0.1.2"),
            page: OURS.into(),
            size,
            image: image.into(),
        };
        let told = std::sync::atomic::AtomicU64::new(0);
        let whole = of(served(b"an image", 8).await, 8);
        let path = whole
            .download(&folder, |here| {
                told.store(here, std::sync::atomic::Ordering::Relaxed);
            })
            .await
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"an image");
        assert_eq!(told.into_inner(), 8);
        // Less than was said, more than was said, and cut off in the middle.
        let short = of(served(b"an im", 5).await, 8);
        assert!(matches!(
            short.download(&folder, |_| ()).await,
            Err(Error::Short)
        ));
        let long = of(served(b"an image and more", 17).await, 8);
        assert!(matches!(
            long.download(&folder, |_| ()).await,
            Err(Error::NotOurs)
        ));
        let cut = of(served(b"an im", 8).await, 8);
        assert!(matches!(
            cut.download(&folder, |_| ()).await,
            Err(Error::Unreachable(_))
        ));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
