//! Files kept in a store in the cloud, or on the web: whose it is, and how
//! it is signed in to. No secret is ever here.

/// Whose store of files it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ObjectStore {
    /// Amazon S3, or `MinIO`, Ceph and others by their endpoint.
    S3,
    /// Cloudflare R2, by the account's id.
    R2,
    /// Google Cloud Storage.
    Gcs,
    /// Azure Blob Storage and Data Lake, by the account's name.
    Azure,
    /// Files at an address of the web, for those let in by a token.
    Web,
}

/// How a store is signed in to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SignIn {
    /// A key's id and its secret, with a session's token where it is one
    /// for now.
    Key,
    /// A profile of the AWS command line's, by its name: its keys, its
    /// single sign-on or the role it takes on.
    Profile,
    /// A token.
    Token,
    /// Azure's own words for an account and its key.
    ConnectionString,
    /// An application registered with Azure.
    Principal,
    /// Whoever `az login` signed in.
    AzureLogin,
    /// Nobody: anyone may read it, but where it is must be said.
    Anyone,
}

impl ObjectStore {
    pub const ALL: [Self; 5] = [Self::S3, Self::R2, Self::Gcs, Self::Azure, Self::Web];

    /// A stable name for saving.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::S3 => "s3",
            Self::R2 => "r2",
            Self::Gcs => "gcs",
            Self::Azure => "azure",
            Self::Web => "web",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|store| store.key() == key)
    }

    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::S3 => "Amazon S3",
            Self::R2 => "Cloudflare R2",
            Self::Gcs => "Google Cloud",
            Self::Azure => "Azure",
            Self::Web => "the web",
        }
    }

    /// The ways it is signed in to, the usual one first.
    #[must_use]
    pub const fn ways(self) -> &'static [SignIn] {
        match self {
            Self::S3 => &[SignIn::Key, SignIn::Profile, SignIn::Anyone],
            Self::R2 => &[SignIn::Key],
            Self::Gcs => &[SignIn::Key, SignIn::Token],
            Self::Azure => &[
                SignIn::Key,
                SignIn::ConnectionString,
                SignIn::Principal,
                SignIn::AzureLogin,
                SignIn::Token,
                SignIn::Anyone,
            ],
            Self::Web => &[SignIn::Token],
        }
    }

    /// The store the files at `path` are in, by how it starts; `None` for
    /// a path on this computer.
    #[must_use]
    pub fn of(path: &str) -> Option<Self> {
        let (scheme, _) = path.split_once("://")?;
        match scheme.to_ascii_lowercase().as_str() {
            "s3" | "s3a" | "s3n" => Some(Self::S3),
            "r2" => Some(Self::R2),
            "gcs" | "gs" => Some(Self::Gcs),
            "az" | "azure" | "abfss" | "abfs" => Some(Self::Azure),
            "https" | "http" => Some(Self::Web),
            _ => None,
        }
    }
}

impl SignIn {
    pub const ALL: [Self; 7] = [
        Self::Key,
        Self::Profile,
        Self::Token,
        Self::ConnectionString,
        Self::Principal,
        Self::AzureLogin,
        Self::Anyone,
    ];

    /// A stable name for saving.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::Profile => "profile",
            Self::Token => "token",
            Self::ConnectionString => "connection-string",
            Self::Principal => "principal",
            Self::AzureLogin => "az-login",
            Self::Anyone => "anyone",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|way| way.key() == key)
    }

    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Key => "Key",
            Self::Profile => "AWS profile",
            Self::Token => "Token",
            Self::ConnectionString => "Connection string",
            Self::Principal => "Service principal",
            Self::AzureLogin => "az login",
            Self::Anyone => "Public",
        }
    }

    /// Whether the person gives a secret for it, to be kept.
    #[must_use]
    pub const fn has_secret(self) -> bool {
        matches!(
            self,
            Self::Key | Self::Token | Self::ConnectionString | Self::Principal
        )
    }
}

/// How a store is signed in to; the secret half is kept with the
/// passwords.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreKeys {
    pub store: ObjectStore,
    pub way: SignIn,
    /// The key's id, the profile's name or the application's id; empty
    /// where there is none.
    pub id: Box<str>,
    pub region: Option<Box<str>>,
    /// `host[:port]` of a store that isn't Amazon's, with `http://` one
    /// without TLS; for R2 the account's id, for Azure its name, and on
    /// the web the address the token is for.
    pub endpoint: Option<Box<str>>,
    pub more: StoreOptions,
}

/// What few stores need besides.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreOptions {
    /// An AWS role the profile takes on, by its ARN.
    pub role: Option<Box<str>>,
    /// What the role's owner asks to be told.
    pub external_id: Option<Box<str>>,
    /// The directory an Azure application or person is in.
    pub tenant: Option<Box<str>>,
    /// The key of AWS KMS files are written with.
    pub kms_key: Option<Box<str>>,
    /// The Google Cloud project that pays for reading.
    pub project: Option<Box<str>>,
    /// The bucket's name is part of the host's, not of the path.
    pub bucket_in_host: bool,
    /// Reading is paid for by who reads.
    pub requester_pays: bool,
    /// The server's certificate isn't checked: one it signed itself.
    pub unchecked: bool,
}

impl StoreKeys {
    /// What it is signed in to with lasts an hour or so, and is asked for
    /// again.
    #[must_use]
    pub const fn runs_out(&self) -> bool {
        matches!(self.way, SignIn::Profile | SignIn::AzureLogin)
    }

    /// Whose store it is and who signs in, in a few words.
    #[must_use]
    pub fn described(&self) -> String {
        let store = self.store.display_name();
        match self.way {
            SignIn::Profile => format!("{store}, profile {}", self.id),
            SignIn::AzureLogin => format!("{store}, as az login"),
            SignIn::Anyone => format!("{store}, public"),
            _ => store.to_owned(),
        }
    }
}

/// A key's secret and its session's token, as the one secret they are kept
/// as: neither ever has a line's end in it.
#[must_use]
pub fn one_secret(secret: &str, session: &str) -> Box<str> {
    if session.is_empty() {
        secret.into()
    } else {
        format!("{secret}\n{session}").into()
    }
}

/// The two of [`one_secret`].
#[must_use]
pub fn secret_and_session(kept: &str) -> (&str, Option<&str>) {
    kept.split_once('\n')
        .map_or((kept, None), |(secret, session)| (secret, Some(session)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_and_ways_in_are_saved_by_a_name_that_stays() {
        for store in ObjectStore::ALL {
            assert_eq!(ObjectStore::from_key(store.key()), Some(store));
            assert_ne!(store.ways(), []);
        }
        for way in SignIn::ALL {
            assert_eq!(SignIn::from_key(way.key()), Some(way));
            assert!(ObjectStore::ALL.iter().any(|s| s.ways().contains(&way)));
        }
        assert_eq!(ObjectStore::from_key("ftp"), None);
    }

    #[test]
    fn a_store_is_told_by_how_its_files_are_written() {
        assert_eq!(ObjectStore::of("s3://lake/shop/"), Some(ObjectStore::S3));
        assert_eq!(ObjectStore::of("R2://lake/"), Some(ObjectStore::R2));
        assert_eq!(ObjectStore::of("gs://lake/"), Some(ObjectStore::Gcs));
        assert_eq!(ObjectStore::of("abfss://a@b/c"), Some(ObjectStore::Azure));
        assert_eq!(
            ObjectStore::of("https://files.example.com/a.duckdb"),
            Some(ObjectStore::Web)
        );
        assert_eq!(ObjectStore::of("/data/lake/"), None);
        assert_eq!(ObjectStore::of("postgres://a@b/c"), None);
    }

    #[test]
    fn a_session_goes_with_its_secret() {
        assert_eq!(secret_and_session("abc"), ("abc", None));
        let kept = one_secret("abc", "token/+=");
        assert_eq!(secret_and_session(&kept), ("abc", Some("token/+=")));
        assert_eq!(&*one_secret("abc", ""), "abc");
    }
}
