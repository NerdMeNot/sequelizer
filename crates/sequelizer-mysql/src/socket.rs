//! Packets over a stream, whole ones only: a read that is given up on in
//! the middle loses nothing.

use std::io;

use sequelizer_net::dial::Wire;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::{Error, Result};

/// The most a packet's part holds; one this long goes on in the next.
const PART: usize = 0x00ff_ffff;
const HEADER: usize = 4;
/// Read at once.
const ROOM: usize = 64 * 1024;

pub struct Socket {
    stream: Box<dyn Wire>,
    /// Read and not yet taken: from `at`.
    held: Vec<u8>,
    at: usize,
    /// The next packet's number, either way.
    number: u8,
    /// How this server puts its answers, agreed as it let us in.
    pub says_more: bool,
    pub no_eof: bool,
}

impl Socket {
    pub fn new(stream: Box<dyn Wire>) -> Self {
        Self::after(stream, 0)
    }

    pub fn after(stream: Box<dyn Wire>, number: u8) -> Self {
        Self {
            stream,
            held: Vec::new(),
            at: 0,
            number,
            says_more: false,
            no_eof: false,
        }
    }

    pub fn into_stream(self) -> Box<dyn Wire> {
        self.stream
    }

    /// Goes on in the exchange there is.
    pub async fn send(&mut self, packet: &[u8]) -> Result<()> {
        let mut rest = packet;
        loop {
            let (part, after) = rest.split_at(rest.len().min(PART));
            let [a, b, c, _] = u32::try_from(part.len()).unwrap_or_default().to_le_bytes();
            self.stream.write_all(&[a, b, c, self.number]).await?;
            self.number = self.number.wrapping_add(1);
            self.stream.write_all(part).await?;
            rest = after;
            if part.len() < PART {
                break;
            }
        }
        Ok(self.stream.flush().await?)
    }

    /// Starts a new one: `command`, then `text`.
    pub async fn ask(&mut self, command: u8, text: &str) -> Result<()> {
        self.number = 0;
        self.send(&[&[command], text.as_bytes()].concat()).await
    }

    /// The next whole packet. One given up on is still there for the next
    /// call.
    pub async fn packet(&mut self) -> Result<Vec<u8>> {
        loop {
            if let Some(packet) = self.take() {
                return Ok(packet);
            }
            self.fill().await?;
        }
    }

    /// The next whole packet, if it is here already.
    pub fn take(&mut self) -> Option<Vec<u8>> {
        let mut packet = Vec::new();
        self.take_into(&mut packet).then_some(packet)
    }

    /// What the next packet, if it is here already, starts with and how
    /// long it is.
    pub fn next(&self) -> Option<(u8, usize)> {
        let held = self.held.get(self.at..)?;
        let (length, _) = whole(held)?;
        Some((held.get(HEADER).copied().unwrap_or_default(), length))
    }

    /// Adds the next packet to `out`; whether there was one here.
    pub fn take_into(&mut self, out: &mut Vec<u8>) -> bool {
        let Some(held) = self.held.get(self.at..) else {
            return false;
        };
        let Some((length, end)) = whole(held) else {
            return false;
        };
        out.reserve(length);
        let mut rest = held.get(..end).unwrap_or_default();
        while let Some((header, after)) = rest.split_at_checked(HEADER) {
            let (part, next) = after
                .split_at_checked(length_of(header))
                .unwrap_or((after, &[]));
            out.extend_from_slice(part);
            self.number = header.last().map_or(0, |number| number.wrapping_add(1));
            rest = next;
        }
        self.at += end;
        if self.at == self.held.len() {
            self.held.clear();
            self.at = 0;
        }
        true
    }

    /// Waits for more; an end is an error.
    pub async fn fill(&mut self) -> Result<()> {
        if self.at > 0 {
            self.held.drain(..self.at);
            self.at = 0;
        }
        self.held.reserve(ROOM);
        if self.stream.read_buf(&mut self.held).await? == 0 {
            return Err(Error::from(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "the server closed the connection",
            )));
        }
        // What a large value took is given back.
        if self.held.capacity() > 16 * ROOM && self.held.len() < ROOM {
            self.held.shrink_to(2 * ROOM);
        }
        Ok(())
    }
}

fn length_of(header: &[u8]) -> usize {
    header
        .iter()
        .take(3)
        .rev()
        .fold(0, |length, byte| (length << 8) | usize::from(*byte))
}

/// The first packet in `held`, if all of it is: its length and where it
/// ends.
fn whole(held: &[u8]) -> Option<(usize, usize)> {
    let (mut length, mut end) = (0, 0);
    loop {
        let part = length_of(held.get(end..end + HEADER)?);
        length += part;
        end += HEADER + part;
        if held.len() < end {
            return None;
        }
        if part < PART {
            return Some((length, end));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs<T>(work: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(work)
    }

    #[test]
    fn a_packet_of_any_length_arrives_whole() {
        runs(async {
            for length in [0, 1, 70_000, PART - 1, PART, PART + 5] {
                let (here, there) = tokio::io::duplex(ROOM);
                let sent = vec![7; length];
                let (mut from, mut to) =
                    (Socket::new(Box::new(here)), Socket::new(Box::new(there)));
                let (wrote, read) = tokio::join!(from.send(&sent), to.packet());
                wrote.unwrap();
                assert!(read.unwrap() == sent, "{length}");
                assert_eq!(from.number, to.number);
            }
        });
    }

    #[test]
    fn a_read_given_up_on_loses_nothing() {
        runs(async {
            let (mut here, there) = tokio::io::duplex(64);
            let mut to = Socket::new(Box::new(there));
            here.write_all(&[3, 0, 0, 0, b'a']).await.unwrap();
            let gave_up = tokio::select! {
                biased;
                packet = to.packet() => Some(packet),
                () = tokio::task::yield_now() => None,
            };
            assert!(gave_up.is_none());
            here.write_all(b"bc").await.unwrap();
            assert_eq!(to.packet().await.unwrap(), b"abc");
            drop(here);
            assert!(to.packet().await.unwrap_err().lost());
        });
    }
}
