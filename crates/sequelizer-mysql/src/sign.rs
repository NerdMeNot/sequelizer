//! Proving a password without sending it: what each way of signing in
//! answers to the server's challenge.
//!
//! SHA-1 is here because `mysql_native_password`, `MariaDB`'s own way in,
//! is made of it. It is used for nothing else.

use sequelizer_net::tls::sha256;

/// `mysql_native_password`: `SHA1(p) ^ SHA1(challenge + SHA1(SHA1(p)))`.
pub fn native(password: &str, challenge: &[u8]) -> Vec<u8> {
    if password.is_empty() {
        return Vec::new();
    }
    let once = sha1(password.as_bytes());
    let twice = sha1(&once);
    either(&once, &sha1(&[challenge, &twice].concat()))
}

/// `caching_sha2_password`: `SHA256(p) ^ SHA256(SHA256(SHA256(p)) +
/// challenge)`.
pub fn caching_sha2(password: &str, challenge: &[u8]) -> Option<Vec<u8>> {
    if password.is_empty() {
        return Some(Vec::new());
    }
    let once = sha256(password.as_bytes())?;
    let twice = sha256(&once)?;
    Some(either(&once, &sha256(&[&twice, challenge].concat())?))
}

fn either(a: &[u8], b: &[u8]) -> Vec<u8> {
    a.iter().zip(b).map(|(a, b)| a ^ b).collect()
}

/// SHA-1 (FIPS 180-4, section 6.1).
fn sha1(data: &[u8]) -> [u8; 20] {
    let bits = u64::try_from(data.len())
        .unwrap_or(u64::MAX)
        .wrapping_mul(8);
    let mut padded = data.to_vec();
    padded.push(0x80);
    padded.resize(padded.len().next_multiple_of(64), 0);
    if padded.len() - data.len() < 9 {
        padded.resize(padded.len() + 64, 0);
    }
    let end = padded.len() - 8;
    padded.truncate(end);
    padded.extend_from_slice(&bits.to_be_bytes());

    let start: [u32; 5] = [
        0x6745_2301,
        0xefcd_ab89,
        0x98ba_dcfe,
        0x1032_5476,
        0xc3d2_e1f0,
    ];
    let hash = padded
        .as_chunks::<64>()
        .0
        .iter()
        .fold(start, |h, b| block(h, b));
    let mut out = [0; 20];
    for (to, from) in out
        .iter_mut()
        .zip(hash.iter().flat_map(|h| h.to_be_bytes()))
    {
        *to = from;
    }
    out
}

fn block(hash: [u32; 5], block: &[u8]) -> [u32; 5] {
    let mut words: Vec<u32> = block
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| {
            word.iter()
                .fold(0, |word, byte| (word << 8) | u32::from(*byte))
        })
        .collect();
    for at in 16..80 {
        let mixed = [3, 8, 14, 16]
            .iter()
            .filter_map(|back| words.get(at - back))
            .fold(0, |mixed, word| mixed ^ word);
        words.push(mixed.rotate_left(1));
    }
    let mixed = words
        .iter()
        .enumerate()
        .fold(hash, |[a, b, c, d, e], (at, word)| {
            let (f, k) = match at {
                0..20 => ((b & c) | (!b & d), 0x5a82_7999),
                20..40 => (b ^ c ^ d, 0x6ed9_eba1),
                40..60 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6_u32),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            [next, a, b.rotate_left(30), c, d]
        });
    std::array::from_fn(|at| {
        let of = |words: &[u32; 5]| words.get(at).copied().unwrap_or_default();
        of(&hash).wrapping_add(of(&mixed))
    })
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().fold(String::new(), |mut out, byte| {
            write!(out, "{byte:02x}").unwrap();
            out
        })
    }

    #[test]
    fn sha1_is_what_the_standard_says() {
        // FIPS 180's own examples, and the lengths around a block's end.
        for (text, hash) in [
            ("abc", "a9993e364706816aba3e25717850c26c9cd0d89d"),
            ("", "da39a3ee5e6b4b0d3255bfef95601890afd80709"),
            (
                "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
                "84983e441c3bd26ebaae4aa1f95129e5e54670f1",
            ),
        ] {
            assert_eq!(hex(&sha1(text.as_bytes())), hash, "{text}");
        }
        let many = "a".repeat(1_000_000);
        assert_eq!(
            hex(&sha1(many.as_bytes())),
            "34aa973cd4c4daa4f61eeb2bdbad27316534016f"
        );
        for (length, hash) in [
            (55, "c1c8bbdc22796e28c0e15163d20899b65621d65a"),
            (56, "c2db330f6083854c99d4b5bfb6e8f29f201be699"),
            (63, "03f09f5b158a7a8cdad920bddc29b81c18a551f5"),
            (64, "0098ba824b5c16427bd7a1122a5a442a25ec644d"),
        ] {
            assert_eq!(hex(&sha1("a".repeat(length).as_bytes())), hash, "{length}");
        }
    }

    #[test]
    fn a_password_is_never_in_the_answer() {
        let challenge = b"01234567890123456789";
        assert_eq!(native("", challenge).len(), 0);
        assert_eq!(caching_sha2("", challenge), Some(Vec::new()));
        assert_eq!(native("sqz", challenge).len(), 20);
        assert_eq!(caching_sha2("sqz", challenge).map(|a| a.len()), Some(32));
        assert_ne!(
            native("sqz", challenge),
            native("sqz", b"another challenge...")
        );
    }
}
