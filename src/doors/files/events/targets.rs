//! Targets: places that the events of any bucket can go to, by a rule of the bucket (rules.rs). Each has a name and belongs to the server.
//! settings.rs says what each kind takes, and has the command manageFileTargets; the other files speak the languages of the kinds.
//!
//! Whoever may set one can have this server connect somewhere, as with web addresses. So the same rules hold (post.rs): a private address has
//! to be named with --fileEventsTo, whatever leads to it, also where a Kafka broker names the others. And a password goes without
//! encryption only to an address that is named there.
mod kafka;
mod pipe;
mod postgres;
mod rabbit;
mod redis;
mod scram;
mod settings;

use super::post::{Fate, REFUSED};
use crate::network::proxies::Proxies;
pub(super) use settings::{CHANGING, all, find};
pub use settings::{KEEPER, arn, command, of_arn};
use settings::Target;
use std::time::{Duration, Instant};

/// Messages for a target wait under this name.
const LANE: &str = "target:";
pub(super) fn lane_of(target: &str) -> String {
    format!("{LANE}{target}")
}
pub(super) fn of_lane(lane: &str) -> Option<&str> {
    lane.strip_prefix(LANE)
}

/// What a target gets.
pub(super) struct Note {
    /// The bucket and the key.
    pub(super) file: String,
    pub(super) is: Is,
    /// Of two notes of a file, the later one has the greater one.
    pub(super) order: String,
    pub(super) at: i64,
    pub(super) json: Vec<u8>,
}
/// What a target that keeps only what is there now makes of it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Is {
    There,
    Gone,
    Same,
}
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Trouble {
    /// Nothing can be told there now.
    Down(String),
    /// The target is there, and doesn't want one of these.
    Refused(String),
}
/// What became of some messages.
pub(super) struct Sent {
    pub(super) taken: Vec<bool>,
    pub(super) trouble: Option<Trouble>,
}
impl Sent {
    fn all(n: usize, r: Result<(), Trouble>) -> Sent {
        Sent { taken: vec![r.is_ok(); n], trouble: r.err() }
    }
    pub(super) fn of(fate: Fate, n: usize) -> Sent {
        Sent::all(
            n,
            match fate {
                Fate::Taken => Ok(()),
                Fate::Refused => Err(Trouble::Refused(REFUSED.into())),
                Fate::Down(why) => Err(Trouble::Down(why.into())),
            },
        )
    }
}
/// A connection to a target, ready to send.
trait Talk: Send {
    /// Sends these, in order.
    fn send(&mut self, all: &[&Note]) -> Sent;
    /// Finds out whether it could, with a message that tells of nothing where that leaves nothing behind for good.
    fn test(&mut self, note: &Note) -> Result<(), Trouble>;
}
fn connect(t: &Target, allowed: &'static Proxies) -> Result<Box<dyn Talk>, Trouble> {
    Ok(match t.kind().name {
        "kafka" => Box::new(kafka::Kafka::open(t, allowed)?),
        "redis" => Box::new(redis::Redis::open(t, allowed)?),
        "postgresql" => Box::new(postgres::Postgres::open(t, allowed)?),
        _ => Box::new(rabbit::Rabbit::open(t, allowed)?),
    })
}

/// A connection that is kept for the next messages.
pub(super) struct Link {
    to: Target,
    talk: Box<dyn Talk>,
    made: Instant,
    used: Instant,
}
impl Link {
    pub(super) fn is_idle(&self) -> bool {
        self.used.elapsed() > Duration::from_secs(30)
    }
    /// (after a while others may stand behind the name, and a topic may have more parts)
    fn fits(&self, t: &Target) -> bool {
        self.to == *t && !self.is_idle() && self.made.elapsed() < Duration::from_secs(300)
    }
}
pub(super) fn send(t: &Target, all: &[Note], allowed: &'static Proxies, link: &mut Option<Link>) -> Sent {
    let mut taken = vec![false; all.len()];
    loop {
        let (mut l, old) = match link.take().filter(|l| l.fits(t)) {
            Some(l) => (l, true),
            None => match connect(t, allowed) {
                Ok(talk) => (Link { to: t.clone(), talk, made: Instant::now(), used: Instant::now() }, false),
                Err(why) => return Sent { taken, trouble: Some(why) },
            },
        };
        let left: Vec<usize> = (0..all.len()).filter(|i| !taken[*i]).collect();
        let sent = l.talk.send(&left.iter().map(|i| &all[*i]).collect::<Vec<_>>());
        left.iter().zip(&sent.taken).for_each(|(i, t)| taken[*i] = *t);
        match sent.trouble {
            // one that the other end has closed meanwhile says nothing about a new one
            Some(Trouble::Down(_)) if old => continue,
            Some(Trouble::Down(_)) => {}
            _ => {
                l.used = Instant::now();
                *link = Some(l);
            }
        }
        return Sent { taken, trouble: sent.trouble };
    }
}
/// None: a message would be taken. Otherwise why not.
fn test(t: &Target, note: &Note, allowed: &'static Proxies) -> Option<String> {
    match connect(t, allowed).and_then(|mut l| l.test(note)) {
        Ok(()) => None,
        Err(Trouble::Down(why) | Trouble::Refused(why)) => Some(why),
    }
}
