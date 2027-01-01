//! Wrong passwords by address. Whoever sends many has to wait before the next one is even looked at: if only the refusal came late, many
//! connections at a time would get round the wait, and a quick answer would tell which password was right. Nobody elsewhere notices, and no
//! name is ever locked, or anyone could lock out anyone. Who has signed in from that address lately has a shorter wait of their own.
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::net::IpAddr;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// So many within WHILE cost nothing: people mistype, and programs have several connections.
const FREE: u32 = 10;
const WHILE: Duration = Duration::from_secs(60);
/// The longest pause between two, for an address, and for a user who has signed in from there within LATELY.
const LONGEST: u64 = 30;
const LONGEST_KNOWN: u64 = 1;
const LATELY: Duration = Duration::from_secs(24 * 3600);
/// Nobody waits longer than this for their turn, or it is not their turn at all.
const PATIENCE: Duration = Duration::from_secs(45);
const PATIENCE_KNOWN: Duration = Duration::from_secs(10);
/// So many wrong ones on one connection, and it is closed.
pub const EACH: u32 = 5;
/// Addresses that are remembered.
const MOST: usize = 100_000;

/// An address, and a user who is known there, or 0 for all others.
type Key = (IpAddr, u64);
struct Wrong {
    n: u32,
    last: Instant,
    /// The turn that was given to the last one who had to wait.
    turn: Instant,
}
#[derive(Default)]
struct All {
    wrong: HashMap<Key, Wrong>,
    /// When these signed in.
    good: HashMap<Key, Instant>,
}
static ALL: LazyLock<Mutex<All>> = LazyLock::new(Mutex::default);

fn lock() -> std::sync::MutexGuard<'static, All> {
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}
fn named(from: IpAddr, who: &str) -> Key {
    static NAMES: LazyLock<RandomState> = LazyLock::new(RandomState::new);
    (household(from), NAMES.hash_one(who) | 1)
}
impl All {
    /// Where this user's tries are counted, and is that only for them?
    fn key(&self, from: IpAddr, who: &str) -> (Key, bool) {
        let k = named(from, who);
        if self.good.get(&k).is_some_and(|t| t.elapsed() < LATELY) { (k, true) } else { ((k.0, 0), false) }
    }
}
/// Someone is about to show a password, which has not been looked at. How long it has to wait for that: no time, most often. An error: too
/// many wait already, or it would be longer than `patient`, so it is not looked at.
pub fn arrives(from: IpAddr, who: &str, patient: bool) -> Result<Duration, Duration> {
    let mut all = lock();
    let (key, known) = all.key(from, who);
    let Some(w) = all.wrong.get_mut(&key).filter(|w| w.last.elapsed() < WHILE) else { return Ok(Duration::ZERO) };
    let pause = pause(w.n, known);
    if pause.is_zero() {
        return Ok(pause);
    }
    let now = Instant::now();
    let turn = (w.turn + pause).max(now);
    let wait = turn - now;
    let most = match (patient, known) {
        (false, _) => Duration::ZERO,
        (_, true) => PATIENCE_KNOWN,
        _ => PATIENCE,
    };
    if wait > most {
        return Err(wait);
    }
    w.turn = turn;
    Ok(wait)
}
/// A password was looked at, and was right or wrong.
pub fn judged(from: IpAddr, who: &str, right: bool) {
    let mut all = lock();
    let now = Instant::now();
    if right {
        if all.good.len() >= MOST {
            all.good.retain(|_, t| t.elapsed() < LATELY);
            if all.good.len() >= MOST {
                all.good.clear();
            }
        }
        all.good.insert(named(from, who), now);
        return;
    }
    if all.wrong.len() >= MOST {
        all.wrong.retain(|_, w| w.last.elapsed() < WHILE);
        if all.wrong.len() >= MOST {
            all.wrong.clear();
        }
    }
    let key = all.key(from, who).0;
    let w = all.wrong.entry(key).or_insert(Wrong { n: 0, last: now, turn: now });
    if w.last.elapsed() >= WHILE {
        w.n = 0;
    }
    (w.n, w.last, w.turn) = (w.n.saturating_add(1), now, w.turn.max(now));
}
fn pause(n: u32, known: bool) -> Duration {
    let most = if known { LONGEST_KNOWN } else { LONGEST };
    Duration::from_secs(n.checked_sub(FREE + 1).map_or(0, |over| (1 << over.min(10)).min(most)))
}
/// Who has one address of the newer kind as a rule has 2^64 of them, which count as one.
pub fn household(from: IpAddr) -> IpAddr {
    match from.to_canonical() {
        IpAddr::V6(a) => IpAddr::V6((u128::from(a) >> 64 << 64).into()),
        a => a,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn waits_grow_and_end_somewhere() {
        let all: Vec<u64> = [1, 10, 11, 12, 13, 14, 15, 16, 17, 99, u32::MAX].map(|n| pause(n, false).as_secs()).into();
        assert_eq!(all, [0, 0, 1, 2, 4, 8, 16, 30, 30, 30, 30]);
        assert_eq!([10, 11, 99].map(|n| pause(n, true).as_secs()), [0, 1, 1]);
        let (a, b) = ("2001:db8:1:2:3::4".parse().unwrap(), "2001:db8:1:2:ffff::9".parse().unwrap());
        assert!(household(a) == household(b) && household(a) != household("2001:db8:1:3::4".parse().unwrap()));
        assert_eq!(household("::ffff:10.0.0.1".parse().unwrap()), "10.0.0.1".parse::<IpAddr>().unwrap());
    }
    #[test]
    fn each_waits_for_the_one_before() {
        let (at, other) = ("203.0.113.7".parse().unwrap(), "203.0.113.8".parse().unwrap());
        judged(at, "ann@admin", true);
        (0..FREE).for_each(|_| judged(at, "bob@admin", false));
        assert_eq!(arrives(at, "bob@admin", false), Ok(Duration::ZERO));
        (0..6).for_each(|_| judged(at, "bob@admin", false));
        // one may wait, and the next would have to do so for too long
        let first = arrives(at, "bob@admin", true).unwrap();
        assert!(first > Duration::from_secs(25) && first <= Duration::from_secs(30));
        assert!(arrives(at, "eve@admin", true).is_err() && arrives(at, "eve@admin", false).is_err());
        // that is nothing to those who come from elsewhere, or are known there
        assert_eq!((arrives(other, "bob@admin", false), arrives(at, "ann@admin", false)), (Ok(Duration::ZERO), Ok(Duration::ZERO)));
        (0..99).for_each(|_| judged(at, "ann@admin", false));
        assert!((0..50).filter(|_| arrives(at, "ann@admin", true).is_ok()).count() <= 11);
    }
}
