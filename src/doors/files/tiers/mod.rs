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
mod proof;
mod settings;

pub use mover::start;
pub use settings::{KEEPER, STANDARD, all, command};

use super::{Card, Far, Files};
use crate::base::err::*;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::doors::limits::Meter;
use crate::doors::web_server::lock;
use std::io::{self, ErrorKind, Read};
use std::collections::BTreeSet;
use std::sync::{Condvar, LazyLock, Mutex, PoisonError};

/// What someone hears who wants a file that can't be had now. The log and the page of the tiers say more.
pub const AWAY: &str = "This file is in cheaper storage, which doesn't give it at the moment. Try again later.";

/// How long the blocks of moved content are that can each be compared with a checksum. None: there are none, as an older version moved it.
pub fn block_of(card: &Card) -> Option<u64> {
    let f = card.far.as_ref()?;
    (f.block > 0 && !f.sums.is_empty() && f.sums.len() as u64 == card.size.div_ceil(f.block)).then_some(f.block)
}
/// The bytes from..to of content that was moved. They are compared with what was stored, for which the whole blocks that they are in are read:
/// their last bytes only come when all is right. None: it is not there any more, so the card has to be read once more.
pub(super) fn read(srv: &Server, card: &Card, far: &Far, from: u64, to: u64) -> Res<Option<Box<dyn Read + Send>>> {
    let block = block_of(card);
    let (begin, end) = block.map_or((from, to), |n| (from / n * n, (to.div_ceil(n) * n).min(card.size)));
    let why = match settings::cloud(srv, &far.tier)? {
        None => "no settings for it are here".to_string(),
        Some(c) => match cloud::Reader::open(&c, &far.name, begin, end) {
            Ok(r) => {
                let proves = block.is_some() || (from, to) == (0, card.size);
                return Ok(Some(match if proves { proof::Proof::new(card, begin, r) } else { Err(r) } {
                    Ok(p) if (begin, end) == (from, to) => Box::new(p),
                    Ok(p) => Box::new(proof::Within::new(p, from - begin, to - from)),
                    Err(r) => Box::new(r),
                }));
            }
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
impl Files {
    /// The card of content that bytes from its middle can be taken of for good: each block of it can be compared. What an older version has
    /// moved has only its ETag, so it is read once as a whole, and gets the checksums of its blocks by that. If nothing says what the whole
    /// was, the card comes back as it is. An error with NO_MATCHING_DOCUMENT: the file was replaced meanwhile.
    pub fn proven(&mut self, card: &Card) -> Res<Card> {
        static BUSY: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
        static DONE: Condvar = Condvar::new();
        struct Alone<'a>(&'a str);
        impl Drop for Alone<'_> {
            fn drop(&mut self) {
                lock(&BUSY).remove(self.0);
                DONE.notify_all();
            }
        }
        let Some(far) = card.far.as_ref().filter(|_| block_of(card).is_none() && proof::ends_by_etag(card).is_some() && card.size > 0) else { return Ok(card.clone()) };
        let mut busy = lock(&BUSY);
        let waited = busy.contains(&far.name);
        while busy.contains(&far.name) {
            busy = DONE.wait(busy).unwrap_or_else(PoisonError::into_inner);
        }
        busy.insert(far.name.clone());
        drop(busy);
        let _alone = Alone(&far.name);
        // (whoever was first has read it for all)
        if waited
            && let Some(now) = self.version(&card.bucket, &card.key, card.version_id())?
            && now.far.as_ref().is_some_and(|f| f.name == far.name)
            && block_of(&now).is_some()
        {
            return Ok(now);
        }
        let mut all = self.open(card, 0, card.size)?.ok_or_else(|| fault(NO_MATCHING_DOCUMENT, "it was changed meanwhile"))?;
        let (mut sums, mut b, mut left) = (proof::Sums::new(card.size), vec![0; 1 << 18], card.size);
        while left > 0 {
            let n = all.read(&mut b)?;
            if n == 0 {
                return err(DAMAGED, "the content of this file is shorter than its card says");
            }
            sums.add(&b[..n]);
            left = left.saturating_sub(n as u64);
        }
        let (sums, block) = sums.done();
        let far = Far { sums, block, ..far.clone() };
        // (they are right also where they can't be noted, as on a member that isn't primary: then the next one reads it all again)
        _ = self.swap_content(card, far.clone());
        Ok(Card { far: Some(far), ..card.clone() })
    }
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
