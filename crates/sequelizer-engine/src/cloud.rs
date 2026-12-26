//! A login a cloud vouches for: the database takes a password made for a
//! few minutes instead of one that is kept. No secret is ever here.

use crate::Engine;

/// Whose it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cloud {
    Aws,
    Azure,
    Google,
}

impl Cloud {
    pub const ALL: [Self; 3] = [Self::Aws, Self::Azure, Self::Google];

    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Aws => "AWS",
            Self::Azure => "Azure",
            Self::Google => "Google",
        }
    }

    /// Those that run `engine`'s databases and vouch for who signs in.
    #[must_use]
    pub const fn vouching_for(engine: Engine) -> &'static [Self] {
        match engine {
            Engine::Postgres | Engine::MySql => &Self::ALL,
            Engine::MariaDb => &[Self::Aws],
            _ => &[],
        }
    }

    /// Whose database is at `host`, where its name says so.
    #[must_use]
    pub fn of_host(host: &str) -> Option<Self> {
        let host = host.to_ascii_lowercase();
        let ends = |ends: &[&str]| ends.iter().any(|end| host.ends_with(end));
        if ends(&[".rds.amazonaws.com", ".rds.amazonaws.com.cn"]) {
            Some(Self::Aws)
        } else if ends(&[".postgres.database.azure.com", ".mysql.database.azure.com"]) {
            Some(Self::Azure)
        } else if ends(&[".sql.goog"]) {
            Some(Self::Google)
        } else {
            None
        }
    }
}

/// Who it signs in as there.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CloudLogin {
    /// A profile of the AWS command line's, and the region the database is
    /// in where neither its address nor the profile says.
    Aws {
        profile: Box<str>,
        region: Option<Box<str>>,
    },
    /// Whoever `az login` signed in, in a tenant other than the usual one.
    Azure { tenant: Option<Box<str>> },
    /// Whoever `gcloud auth login` signed in.
    Google,
}

impl CloudLogin {
    #[must_use]
    pub const fn cloud(&self) -> Cloud {
        match self {
            Self::Aws { .. } => Cloud::Aws,
            Self::Azure { .. } => Cloud::Azure,
            Self::Google => Cloud::Google,
        }
    }

    /// In a line: `AWS, as the profile work`.
    #[must_use]
    pub fn described(&self) -> String {
        match self {
            Self::Aws { profile, .. } => format!("AWS, as the profile {profile}"),
            Self::Azure { .. } => "Azure, as whoever az login signed in".to_owned(),
            Self::Google => "Google, as whoever gcloud auth login signed in".to_owned(),
        }
    }

    /// For saving. A profile's name may hold anything, so it comes last.
    #[must_use]
    pub fn key(&self) -> String {
        match self {
            Self::Aws { profile, region } => {
                format!("aws:{}:{profile}", region.as_deref().unwrap_or_default())
            }
            Self::Azure { tenant } => format!("azure:{}", tenant.as_deref().unwrap_or_default()),
            Self::Google => "google".to_owned(),
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        let some = |text: &str| (!text.is_empty()).then(|| text.into());
        if key == "google" {
            return Some(Self::Google);
        }
        match key.split_once(':')? {
            ("aws", rest) => {
                let (region, profile) = rest.split_once(':')?;
                Some(Self::Aws {
                    profile: profile.into(),
                    region: some(region),
                })
            }
            ("azure", tenant) => Some(Self::Azure {
                tenant: some(tenant),
            }),
            _ => None,
        }
    }
}

/// The region in a database's address at Amazon's:
/// `shop.abc123.eu-west-1.rds.amazonaws.com`.
#[must_use]
pub fn region_of(host: &str) -> Option<&str> {
    let (before, _) = host.split_once(".rds.amazonaws.com")?;
    let region = before.rsplit('.').next()?;
    // A region ends in a number; a name before the address might not.
    (region.contains('-') && region.ends_with(|c: char| c.is_ascii_digit())).then_some(region)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_login_is_kept_as_text_and_read_back() {
        for login in [
            CloudLogin::Aws {
                profile: "work: eu".into(),
                region: None,
            },
            CloudLogin::Aws {
                profile: "default".into(),
                region: Some("eu-west-1".into()),
            },
            CloudLogin::Azure { tenant: None },
            CloudLogin::Azure {
                tenant: Some("acme.eu".into()),
            },
            CloudLogin::Google,
        ] {
            assert_eq!(CloudLogin::from_key(&login.key()), Some(login));
        }
        for other in ["", "system", "aws:work", "gcp:x"] {
            assert_eq!(CloudLogin::from_key(other), None, "{other}");
        }
    }

    #[test]
    fn an_address_says_whose_it_is_and_in_which_region() {
        let amazon = "shop.abc123.eu-west-1.rds.amazonaws.com";
        assert_eq!(Cloud::of_host(amazon), Some(Cloud::Aws));
        assert_eq!(region_of(amazon), Some("eu-west-1"));
        assert_eq!(
            Cloud::of_host("Shop.Postgres.Database.Azure.com"),
            Some(Cloud::Azure)
        );
        assert_eq!(Cloud::of_host("10.0.0.4"), None);
        assert_eq!(region_of("db.example.eu"), None);
        assert_eq!(region_of("shop.rds.amazonaws.com"), None);
    }
}
