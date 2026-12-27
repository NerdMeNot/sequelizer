//! How a server that this Mac can't reach by itself is reached: through an
//! SSH bastion, a proxy, or a program of the person's own that opens a
//! port here. No secret is ever here.

use crate::check::{Route, SshKey};

/// What a connection goes through. One at a time.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Way {
    Bastion(Route),
    Proxy(Proxy),
    Helper(Helper),
}

/// A proxy, which looks the database's name up itself.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Proxy {
    pub kind: ProxyKind,
    pub host: Box<str>,
    pub port: u16,
    /// Who signs in to it, where it asks. The password travels apart.
    pub user: Option<Box<str>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProxyKind {
    /// SOCKS 5, as `ssh -D` and most VPN clients open.
    Socks,
    /// An HTTP proxy that lets `CONNECT` through.
    Http,
}

impl ProxyKind {
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Socks => "SOCKS 5",
            Self::Http => "HTTP",
        }
    }

    #[must_use]
    pub const fn default_port(self) -> u16 {
        match self {
            Self::Socks => 1080,
            Self::Http => 3128,
        }
    }
}

/// A program on this Mac that Sequelizer starts to open a port to the
/// database, and stops once nothing uses it. It signs in by itself.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Helper {
    /// `kubectl port-forward`: the database's host is a service's name, or
    /// `pod/` and a pod's.
    Kubernetes {
        /// `None`: the current one.
        context: Option<Box<str>>,
        /// `None`: the one in the host's name, else the context's.
        namespace: Option<Box<str>>,
    },
    /// Session Manager through an instance that reaches the database.
    Ssm {
        instance: Box<str>,
        profile: Option<Box<str>>,
        region: Option<Box<str>>,
    },
    /// `cloud-sql-proxy`: the database's host is the instance's connection
    /// name, `project:region:instance`.
    CloudSql {
        /// To the instance's private address.
        private: bool,
    },
}

impl Helper {
    /// The program started, as it is called in a terminal.
    #[must_use]
    pub const fn program(&self) -> &'static str {
        match self {
            Self::Kubernetes { .. } => "kubectl",
            Self::Ssm { .. } => "aws",
            Self::CloudSql { .. } => "cloud-sql-proxy",
        }
    }

    /// What it reaches into, as people call it.
    #[must_use]
    pub const fn display_name(&self) -> &'static str {
        match self {
            Self::Kubernetes { .. } => "Kubernetes",
            Self::Ssm { .. } => "AWS Session Manager",
            Self::CloudSql { .. } => "the Cloud SQL proxy",
        }
    }
}

/// What parts a way kept as text: nothing typed in a field holds it.
const BETWEEN: char = '\t';

impl Way {
    #[must_use]
    pub const fn bastion(&self) -> Option<&Route> {
        match self {
            Self::Bastion(route) => Some(route),
            Self::Proxy(_) | Self::Helper(_) => None,
        }
    }

    #[must_use]
    pub const fn helper(&self) -> Option<&Helper> {
        match self {
            Self::Helper(helper) => Some(helper),
            Self::Bastion(_) | Self::Proxy(_) => None,
        }
    }

    /// Whether signing in to it may need a secret: a key's passphrase, or
    /// a password.
    #[must_use]
    pub const fn has_secret(&self) -> bool {
        match self {
            Self::Bastion(route) => !matches!(route.key, SshKey::Agent),
            Self::Proxy(proxy) => proxy.user.is_some(),
            Self::Helper(_) => false,
        }
    }

    /// In a few words: `ana@gate:22`, `SOCKS 5 proxy at proxy.corp:1080`.
    #[must_use]
    pub fn described(&self) -> String {
        let named = |name: &str, more: &Option<Box<str>>| match more {
            Some(more) => format!("{name}, {more}"),
            None => name.to_owned(),
        };
        match self {
            Self::Bastion(route) => {
                let first = route
                    .jump
                    .as_ref()
                    .map_or_else(String::new, |jump| format!(", through {}", jump.host));
                format!("{}@{}:{}{first}", route.user, route.host, route.port)
            }
            Self::Proxy(proxy) => {
                let kind = proxy.kind.display_name();
                format!("{kind} proxy at {}:{}", proxy.host, proxy.port)
            }
            Self::Helper(Helper::Kubernetes { context, .. }) => named("Kubernetes", context),
            Self::Helper(Helper::Ssm { instance, .. }) => {
                format!("AWS Session Manager, {instance}")
            }
            Self::Helper(Helper::CloudSql { .. }) => "Cloud SQL proxy".to_owned(),
        }
    }

    /// For saving; a bastion is kept in columns of its own.
    #[must_use]
    pub fn key(&self) -> Option<String> {
        let or_empty = |text: &Option<Box<str>>| text.as_deref().unwrap_or_default().to_owned();
        let parts: Vec<String> = match self {
            Self::Bastion(_) => return None,
            Self::Proxy(proxy) => vec![
                match proxy.kind {
                    ProxyKind::Socks => "socks",
                    ProxyKind::Http => "http",
                }
                .to_owned(),
                proxy.host.to_string(),
                proxy.port.to_string(),
                or_empty(&proxy.user),
            ],
            Self::Helper(Helper::Kubernetes { context, namespace }) => vec![
                "kubernetes".to_owned(),
                or_empty(context),
                or_empty(namespace),
            ],
            Self::Helper(Helper::Ssm {
                instance,
                profile,
                region,
            }) => vec![
                "ssm".to_owned(),
                instance.to_string(),
                or_empty(profile),
                or_empty(region),
            ],
            Self::Helper(Helper::CloudSql { private }) => vec![
                "cloudsql".to_owned(),
                if *private { "private" } else { "" }.to_owned(),
            ],
        };
        Some(parts.join(&BETWEEN.to_string()))
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        let parts: Vec<&str> = key.split(BETWEEN).collect();
        let some = |text: &str| (!text.is_empty()).then(|| text.into());
        Some(match *parts.as_slice() {
            [kind @ ("socks" | "http"), host, port, user] => Self::Proxy(Proxy {
                kind: if kind == "http" {
                    ProxyKind::Http
                } else {
                    ProxyKind::Socks
                },
                host: host.into(),
                port: port.parse().ok()?,
                user: some(user),
            }),
            ["kubernetes", context, namespace] => Self::Helper(Helper::Kubernetes {
                context: some(context),
                namespace: some(namespace),
            }),
            ["ssm", instance, profile, region] => Self::Helper(Helper::Ssm {
                instance: instance.into(),
                profile: some(profile),
                region: some(region),
            }),
            ["cloudsql", private] => Self::Helper(Helper::CloudSql {
                private: private == "private",
            }),
            _ => return None,
        })
    }
}

/// Whether `host` is what Google calls an instance's connection name:
/// `project:region:instance`.
#[must_use]
pub fn is_instance(host: &str) -> bool {
    let plain = |part: &str| {
        part.starts_with(|c: char| c.is_ascii_lowercase())
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
    };
    let parts: Vec<&str> = host.split(':').collect();
    // A project may be a company's: `example.com:shop:region:instance`.
    matches!(parts.len(), 3 | 4)
        && parts.iter().all(|part| plain(part))
        && parts.iter().rev().nth(1).is_some_and(|r| r.contains('-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_way_is_kept_as_text_and_read_back() {
        let proxy = |kind, user: Option<&str>| {
            Way::Proxy(Proxy {
                kind,
                host: "proxy.corp".into(),
                port: 1080,
                user: user.map(Into::into),
            })
        };
        for way in [
            proxy(ProxyKind::Socks, None),
            proxy(ProxyKind::Http, Some("ana:eu")),
            Way::Helper(Helper::Kubernetes {
                context: Some("arn:aws:eks:eu-west-1:1:cluster/shop".into()),
                namespace: None,
            }),
            Way::Helper(Helper::Ssm {
                instance: "i-0abc".into(),
                profile: Some("work: eu".into()),
                region: None,
            }),
            Way::Helper(Helper::CloudSql { private: true }),
            Way::Helper(Helper::CloudSql { private: false }),
        ] {
            assert_eq!(Way::from_key(&way.key().unwrap()), Some(way));
        }
        for other in ["", "socks\thost", "http\th\tx\t", "ssh\ta\tb\tc"] {
            assert_eq!(Way::from_key(other), None, "{other}");
        }
        // A bastion has columns of its own.
        assert_eq!(Way::Bastion(Route::new("gate", "ana")).key(), None);
    }

    #[test]
    fn an_instance_is_told_from_an_address() {
        for name in ["shop:europe-west1:main", "example.com:shop:us-east1:db-2"] {
            assert!(is_instance(name), "{name}");
        }
        for other in [
            "db.eu",
            "::1",
            "fe80::1:2",
            "a:b",
            "shop:eu:main",
            "--x:e-1:y",
        ] {
            assert!(!is_instance(other), "{other}");
        }
    }
}
