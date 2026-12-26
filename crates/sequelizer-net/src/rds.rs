//! The password a database at Amazon's takes from a login that IAM vouches
//! for: a request to connect, signed (Signature Version 4), good for a
//! quarter of an hour. Nobody is asked for it: it is made here.

use std::fmt::{self, Write as _};

use crate::tls::sha256;

/// Who signs.
#[derive(Clone, Copy)]
pub struct Signer<'a> {
    pub id: &'a str,
    pub secret: &'a str,
    pub session: Option<&'a str>,
    pub region: &'a str,
}

/// Without its secrets.
impl fmt::Debug for Signer<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Signer")
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

/// The password for `user` at `host:port`, made at `now`:
/// `20130524T000000Z`. `None` only where this build can't hash.
#[must_use]
pub fn password(
    (host, port): (&str, u16),
    user: &str,
    signer: &Signer<'_>,
    now: &str,
) -> Option<String> {
    let asked = Asked {
        service: "rds-db",
        at: &format!("{host}:{port}"),
        path: "/",
        says: &[("Action", "connect"), ("DBUser", user)],
        lasts: 900,
        body: &hex(&sha256(b"")?),
    };
    signed(&asked, signer, now)
}

/// A request that is an address.
struct Asked<'a> {
    service: &'a str,
    at: &'a str,
    path: &'a str,
    says: &'a [(&'a str, &'a str)],
    /// Seconds.
    lasts: u32,
    /// What its body hashes to.
    body: &'a str,
}

fn signed(asked: &Asked<'_>, signer: &Signer<'_>, now: &str) -> Option<String> {
    let Asked {
        service,
        at,
        path,
        says,
        lasts,
        body,
    } = asked;
    let region = signer.region;
    let day = now.get(..8)?;
    let scope = format!("{day}/{region}/{service}/aws4_request");
    let who = format!("{}/{scope}", signer.id);
    let lasts = lasts.to_string();
    let mut says: Vec<(&str, &str)> = says
        .iter()
        .copied()
        .chain([
            ("X-Amz-Algorithm", "AWS4-HMAC-SHA256"),
            ("X-Amz-Credential", &who),
            ("X-Amz-Date", now),
            ("X-Amz-Expires", &lasts),
            ("X-Amz-SignedHeaders", "host"),
        ])
        .chain(signer.session.map(|told| ("X-Amz-Security-Token", told)))
        .collect();
    says.sort_unstable();
    let query = says
        .iter()
        .map(|(name, value)| format!("{name}={}", escaped(value)))
        .collect::<Vec<_>>()
        .join("&");
    let whole = format!("GET\n{path}\n{query}\nhost:{at}\n\nhost\n{body}");
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{now}\n{scope}\n{}",
        hex(&sha256(whole.as_bytes())?)
    );
    let key = format!("AWS4{}", signer.secret);
    let key = [day, region, service, "aws4_request", &to_sign]
        .into_iter()
        .try_fold(Box::from(key.as_bytes()), |key, said| {
            keyed_hash(&key, said.as_bytes())
        })?;
    Some(format!("{at}{path}?{query}&X-Amz-Signature={}", hex(&key)))
}

/// HMAC-SHA-256 (RFC 2104).
fn keyed_hash(key: &[u8], said: &[u8]) -> Option<Box<[u8]>> {
    const BLOCK: usize = 64;
    let short;
    let key = if key.len() > BLOCK {
        short = sha256(key)?;
        &short
    } else {
        key
    };
    let pad = |with: u8| {
        let filled = key.iter().copied().chain(std::iter::repeat(0)).take(BLOCK);
        filled.map(move |byte| byte ^ with)
    };
    let inner: Vec<u8> = pad(0x36).chain(said.iter().copied()).collect();
    let inner = sha256(&inner)?;
    let outer: Vec<u8> = pad(0x5c).chain(inner.iter().copied()).collect();
    sha256(&outer)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, byte| {
        // Writing to a `String` can't fail.
        write!(out, "{byte:02x}").ok();
        out
    })
}

fn escaped(text: &str) -> String {
    text.bytes().fold(String::new(), |mut out, byte| {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            // Writing to a `String` can't fail.
            write!(out, "%{byte:02X}").ok();
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Amazon's own example keys, which open nothing.
    const EXAMPLE: Signer<'_> = Signer {
        id: "AKIAIOSFODNN7EXAMPLE",
        secret: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        session: None,
        region: "us-east-1",
    };

    /// The signed address Amazon's documentation works out for S3.
    #[test]
    fn it_signs_as_amazons_example_does() {
        let asked = Asked {
            service: "s3",
            at: "examplebucket.s3.amazonaws.com",
            path: "/test.txt",
            says: &[],
            lasts: 86_400,
            body: "UNSIGNED-PAYLOAD",
        };
        let signed = signed(&asked, &EXAMPLE, "20130524T000000Z").unwrap();
        let (_, signature) = signed.split_once("&X-Amz-Signature=").unwrap();
        assert_eq!(
            signature,
            "aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404"
        );
    }

    /// RFC 4231's cases of a short key and one longer than a block.
    #[test]
    fn a_keyed_hash_is_as_the_standard_has_it() {
        let short = keyed_hash(b"Jefe", b"what do ya want for nothing?").unwrap();
        assert_eq!(
            hex(&short),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        let long = keyed_hash(
            &[0xaa; 131],
            b"Test Using Larger Than Block-Size Key - Hash Key First",
        );
        assert_eq!(
            hex(&long.unwrap()),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn a_password_names_the_login_and_the_session() {
        let signer = Signer {
            session: Some("to/ken="),
            ..EXAMPLE
        };
        let at = ("db.abc.us-east-1.rds.amazonaws.com", 5432);
        let made = password(at, "ana@acme", &signer, "20261226T221334Z").unwrap();
        assert!(made.starts_with(
            "db.abc.us-east-1.rds.amazonaws.com:5432/?Action=connect&DBUser=ana%40acme&"
        ));
        assert!(made.contains("X-Amz-Security-Token=to%2Fken%3D"), "{made}");
        assert!(made.contains("%2F20261226%2Fus-east-1%2Frds-db%2Faws4_request"));
        assert!(!made.contains(EXAMPLE.secret));
        // As `aws rds generate-db-auth-token` signed it at that moment.
        assert!(
            made.ends_with("5aa96a654337f8c84c84159abc27f42f0b93e0fb3305099f2e7a0df2e4ecc3ec"),
            "{made}"
        );
    }
}
