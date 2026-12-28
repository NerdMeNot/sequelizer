//! A newer Sequelizer: found among GitHub's releases ([`newest`]), brought
//! here ([`Release::download`]), checked and laid beside the app
//! ([`Place::lay`]), and put in its place ([`Laid::swap`]).
//!
//! What makes a download ours is its signature, never where it came from:
//! macOS checks that the image, and the app in it, are signed by our team
//! and notarised by Apple, before anything of either is used. The version
//! in it must be the one that was offered, so an older one can't be passed
//! off as new. Until the swap, which is two renames, the app that runs is
//! left as it is.

mod place;
mod release;

pub use place::{Laid, Place};
pub use release::{Release, Version, newest};

/// Why there is no update, in words for the person.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("GitHub couldn’t be reached: {0}")]
    Unreachable(Box<str>),
    #[error("GitHub answered with something that isn’t a list of releases ({0})")]
    Garbled(Box<str>),
    #[error("The download stopped before its end")]
    Short,
    #[error("The download couldn’t be kept: {0}")]
    Unkept(std::io::Error),
    #[error("What was downloaded isn’t signed by Sequelizer’s makers, so it wasn’t opened")]
    NotOurs,
    #[error("The download holds version {0}, not the one that was offered")]
    Another(Box<str>),
    #[error("The download couldn’t be opened: {0}")]
    Unopened(Box<str>),
    #[error("{0}")]
    NoPlace(Box<str>),
    #[error("The new version couldn’t be put in place, and this one is as it was: {0}")]
    Unplaced(std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;
