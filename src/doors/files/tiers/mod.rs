//! Cheaper storage elsewhere, for files that are old. Rules of a bucket say which files go there and when (rules.rs), a thread moves them
//! (mover.rs), and whoever gets such a file gets it from there, through this server, as if nothing had happened.
//!
//! The card of a file stays here with all that is known of it. Only its content goes, into an object of its own with a name that is used
//! once, and the card says where (card.rs, `Far`). The order of steps is what makes it safe:
//!
//! 1. A document in the collection `moved` says that there will be such an object (left.rs), so that none is ever forgotten there.
//! 2. The content is copied, with checksums that the service compares. Then the object is looked at: is it there, as long as it should be,
//!    and do its beginning and its end come back as they were?
//! 3. One write puts the place of the new copy into the card, if the file is still the same one.
//! 4. Only when that is confirmed the content here goes.
//!
//! When the file is deleted or replaced, the object is not needed any more. `moved` says so then, and it is deleted there some time later.
mod azure;
mod cloud;
mod google;
mod left;
mod mover;
mod settings;

pub use mover::start;
pub use settings::{KEEPER, STANDARD, all, command};

use super::Far;
use crate::base::err::*;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::doors::limits::Meter;
use crate::doors::web_server::lock;
use std::io::{self, ErrorKind, Read};
use std::sync::{LazyLock, Mutex};

/// What someone hears who wants a file that can't be had now. The log and the page of the tiers say more.
pub const AWAY: &str = "This file is in cheaper storage, which doesn't give it at the moment. Try again later.";

/// The bytes from..to of content that was moved. None: it is not there any more, so the card has to be read once more.
pub(super) fn read(srv: &Server, far: &Far, from: u64, to: u64) -> Res<Option<Box<dyn Read + Send>>> {
    let why = match settings::cloud(srv, &far.tier)? {
        None => "no settings for it are here".to_string(),
        Some(c) => match cloud::Reader::open(&c, &far.name, from, to) {
            Ok(r) => return Ok(Some(Box::new(r))),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                tell(&format!("{} is not in the cheaper storage {}", far.name, far.tier));
                return Ok(None);
            }
            Err(e) => told(&e),
        },
    };
    mover::fails(&far.tier, &why);
    tell(&format!("a file in the cheaper storage {} could not be read: {why}", far.tier));
    err(HOST_UNREACHABLE, AWAY)
}
fn told(e: &io::Error) -> String {
    match e.kind() {
        ErrorKind::UnexpectedEof => "it closes the connection".into(),
        ErrorKind::TimedOut | ErrorKind::WouldBlock => "it doesn't answer in time".into(),
        _ => e.to_string(),
    }
}
fn tell(what: &str) {
    static TOLD: LazyLock<Mutex<Meter>> = LazyLock::new(Mutex::default);
    if lock(&TOLD).tells() {
        say('W', "STORAGE", &format!("{what}. Others that fail soon after it are not told of"));
    }
}
