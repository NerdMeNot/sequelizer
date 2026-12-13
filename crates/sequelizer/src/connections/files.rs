//! Files the person chooses on the sheet (the server's CA certificate, a
//! client certificate and its key, an SSH key), read once off the UI
//! thread, checked, and copied into Sequelizer: the originals aren't read
//! again. Certificates go to Sequelizer's own file; keys go only to the
//! secrets, never to the store, even when one file held both.

use std::path::Path;

use sequelizer_store::KeptFile;

/// The largest file taken: certificates and keys are a few KiB, and a
/// bigger file is the wrong one.
const LARGEST: u64 = 256 * 1024;

/// A file chosen, as read: what it was called, and its bytes. Blocking:
/// call it off the UI thread.
pub fn read(path: &Path) -> Result<KeptFile, String> {
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let size = std::fs::metadata(path)
        .map_err(|error| format!("{name}: {error}"))?
        .len();
    if size > LARGEST {
        return Err(format!(
            "{name} is {size} bytes: too large for a certificate or a key."
        ));
    }
    let bytes = std::fs::read(path).map_err(|error| format!("{name}: {error}"))?;
    Ok(KeptFile {
        name: name.into(),
        pem: bytes.into(),
    })
}

/// The PEM blocks in `text`: each one's label (`CERTIFICATE`,
/// `OPENSSH PRIVATE KEY`) and its whole text, BEGIN to END.
fn blocks(text: &str) -> Vec<(&str, String)> {
    let mut found = Vec::new();
    let mut open: Option<(&str, Vec<&str>)> = None;
    for line in text.lines().map(str::trim) {
        let begin = line
            .strip_prefix("-----BEGIN ")
            .and_then(|rest| rest.strip_suffix("-----"));
        match (&mut open, begin) {
            (None, Some(label)) => open = Some((label, vec![line])),
            (Some((label, lines)), _) => {
                lines.push(line);
                if line
                    .strip_prefix("-----END ")
                    .and_then(|rest| rest.strip_suffix("-----"))
                    == Some(*label)
                {
                    let block = lines.join("\n") + "\n";
                    found.push((*label, block));
                    open = None;
                }
            }
            (None, None) => {}
        }
    }
    found
}

/// The certificates in `file`, alone, or why there are none.
fn certificates(file: &KeptFile) -> Result<String, String> {
    let text = std::str::from_utf8(&file.pem)
        .map_err(|_| format!("{} isn't a PEM file (text).", file.name))?;
    let certs: String = blocks(text)
        .into_iter()
        .filter(|(label, _)| *label == "CERTIFICATE")
        .map(|(_, block)| block)
        .collect();
    if certs.is_empty() {
        Err(format!("{} holds no certificate.", file.name))
    } else {
        Ok(certs)
    }
}

/// The first private key in `file`, or none.
fn private_key(file: &KeptFile) -> Option<String> {
    let text = std::str::from_utf8(&file.pem).ok()?;
    blocks(text)
        .into_iter()
        .find(|(label, _)| label.ends_with("PRIVATE KEY"))
        .map(|(_, block)| block)
}

/// The server's CA certificate, chosen: only its certificates are kept,
/// checked as the connection will read them.
pub fn ca(file: KeptFile) -> Result<KeptFile, String> {
    let certs = certificates(&file)?;
    sequelizer_pg::TlsFiles::read_ca(certs.as_bytes())
        .map_err(|error| format!("{}: {error}", file.name))?;
    Ok(KeptFile {
        name: file.name,
        pem: certs.into_bytes().into(),
    })
}

/// A client certificate and its key, chosen as one file holding both or
/// as two: the certificate to keep, and the key for the secrets.
pub fn client(files: &[KeptFile]) -> Result<(KeptFile, Box<str>), String> {
    let (file, certs) = files
        .iter()
        .find_map(|file| certificates(file).ok().map(|certs| (file, certs)))
        .ok_or("None of these holds a certificate.")?;
    let key = files
        .iter()
        .find_map(private_key)
        .ok_or("Choose its key too: none of these holds a private key.")?;
    sequelizer_pg::TlsFiles::read_client(certs.as_bytes(), key.as_bytes())
        .map_err(|error| error.to_string())?;
    Ok((
        KeptFile {
            // The store's copy is named as the certificate's file was.
            name: file.name.clone(),
            pem: certs.into_bytes().into(),
        },
        key.into(),
    ))
}

/// An SSH private key, chosen or pasted: its text, for the secrets, or why
/// it isn't one (a public key, most often).
pub fn ssh_key(name: &str, text: &str) -> Result<Box<str>, String> {
    if text.trim_start().starts_with("ssh-") {
        return Err(format!(
            "{name} is a public key: choose the private one (the file without .pub)."
        ));
    }
    blocks(text)
        .into_iter()
        .find(|(label, _)| label.ends_with("PRIVATE KEY"))
        .map(|(_, block)| block.into())
        .ok_or_else(|| format!("{name} holds no private key."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, text: &str) -> KeptFile {
        KeptFile {
            name: name.into(),
            pem: text.as_bytes().into(),
        }
    }

    const CERT: &str = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----";
    const KEY: &str = "-----BEGIN PRIVATE KEY-----\nBBBB\n-----END PRIVATE KEY-----";

    #[test]
    fn a_combined_file_is_split_and_its_key_never_kept_with_the_certificate() {
        let both = file("client.pem", &format!("{KEY}\n{CERT}\n"));
        let certs = certificates(&both).unwrap();
        assert!(certs.contains("CERTIFICATE"));
        assert!(!certs.contains("PRIVATE KEY"), "{certs}");
        assert!(private_key(&both).unwrap().contains("BBBB"));
    }

    #[test]
    fn what_isnt_a_certificate_or_a_key_is_said_not_taken() {
        assert!(ca(file("notes.txt", "hello")).is_err());
        assert!(ca(file("bytes.der", "\u{0}\u{1}")).is_err());
        // A certificate whose body isn't one: refused by the reader.
        assert!(ca(file("ca.pem", CERT)).is_err());
        assert!(
            client(&[file("cert.pem", CERT)])
                .unwrap_err()
                .contains("key")
        );
        let public = ssh_key("id_ed25519.pub", "ssh-ed25519 AAAAC3Nz me@mac");
        assert!(public.unwrap_err().contains("public key"));
        assert!(ssh_key("notes", "hello").is_err());
    }

    #[test]
    fn an_openssh_key_is_taken_whole() {
        let text =
            "-----BEGIN OPENSSH PRIVATE KEY-----\nb3Bl\nbnNz\n-----END OPENSSH PRIVATE KEY-----\n";
        assert_eq!(&*ssh_key("id_ed25519", text).unwrap(), text);
    }

    #[test]
    fn an_unfinished_block_is_no_block() {
        assert_eq!(blocks("-----BEGIN CERTIFICATE-----\nAAAA\n"), []);
    }
}
