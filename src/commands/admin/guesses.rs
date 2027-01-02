//! Wrong passwords by address and name. Whoever sends many has to wait before the next one is even looked at: if only the refusal came late,
//! many connections at a time would get round the wait, and a quick answer would tell which password was right. Each name has a turn of its own,
//! whether there is such a user or not, so that those who guess at one name, or at thousands that don't exist, take no turn from anyone else at
//! the same address. What they do together: a name there has fewer tries that cost nothing, and all names that have not signed in there lately
//! share turns, or one password could be tried on every user at full speed. Nobody elsewhere notices.
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::net::IpAddr;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// So many for a name within WHILE cost nothing: people mistype, and programs have several connections.
const FREE: u32 = 10;
/// The same where an address has sent so many for all names together, as those who try one password on many users do.
const FREE_THERE: u32 = 2;
const MANY: u32 = 30;
const WHILE: Duration = Duration::from_secs(60);
/// After MANY, the names that are not known there have this pause between two of all of them, and after so many a longer one. Not much longer:
/// someone else there who signs in for the first time has to get a turn among those who guess before PATIENCE ends.
const VERY_MANY: u32 = 100;
const SHARED: Duration = Duration::from_millis(100);
const SHARED_LONG: Duration = Duration::from_millis(250);
/// The longest pause between two in milliseconds, for most names and for a user who has signed in from there within LATELY. Not more: someone at
/// the same address may send wrong ones for this very name, and who has the right one waits with them.
const LONGEST: u64 = 2000;
const LONGEST_KNOWN: u64 = 700;
const LATELY: Duration = Duration::from_secs(24 * 3600);
/// Nobody waits longer than this for their turn. Programs give up after 20 to 30 seconds.
pub const PATIENCE: Duration = Duration::from_secs(20);
/// The same where a thread waits for nothing else. So many may do that, and so many of them for one name: others need the threads too.
const PATIENCE_HERE: Duration = Duration::from_secs(12);
const MOST_HERE: usize = 12;
const MOST_HERE_EACH: usize = 6;
/// So many wrong ones on one connection, and it is closed.
pub const EACH: u32 = 5;
/// Addresses that are remembered.
const MOST: usize = 100_000;

/// An address and a name, or 0 for all names.
type Key = (IpAddr, u64);
struct Wrong {
    n: u32,
    last: Instant,
    /// When the last one had its turn.
    turn: Instant,
}
#[derive(Default)]
struct All {
    wrong: HashMap<Key, Wrong>,
    /// When these signed in.
    good: HashMap<Key, Instant>,
    /// Who waits here(), the first first, and the number of the next one.
    here: Vec<(Key, u64)>,
    next: u64,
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
    /// Wrong ones of late.
    fn of_late(&self, k: &Key) -> Option<&Wrong> {
        self.wrong.get(k).filter(|w| w.last.elapsed() < WHILE)
    }
    /// See arrives(). `own`: the turns of this name count, not only those that names share.
    fn turn(&mut self, key: Key, own: bool) -> Result<(), Duration> {
        let every = (key.0, 0);
        let known = self.good.get(&key).is_some_and(|t| t.elapsed() < LATELY);
        let there = self.of_late(&every).map_or(0, |w| w.n);
        let of_name = self.of_late(&key).filter(|_| own).map_or(Duration::ZERO, |w| pause(w.n, known, there >= MANY));
        let shared = match there {
            _ if known => Duration::ZERO,
            0..MANY => Duration::ZERO,
            MANY..VERY_MANY => SHARED,
            _ => SHARED_LONG,
        };
        let waits = [(key, of_name), (every, shared)];
        let now = Instant::now();
        let left = waits.iter().filter(|w| !w.1.is_zero()).map(|(k, p)| (self.wrong[k].turn + *p).saturating_duration_since(now)).max().unwrap_or_default();
        if !left.is_zero() {
            return Err(left);
        }
        waits.iter().filter(|w| !w.1.is_zero()).for_each(|(k, _)| self.wrong.get_mut(k).unwrap().turn = now);
        Ok(())
    }
    fn count(&mut self, key: Key) {
        let now = Instant::now();
        let w = self.wrong.entry(key).or_insert(Wrong { n: 0, last: now, turn: now });
        if w.last.elapsed() >= WHILE {
            w.n = 0;
        }
        (w.n, w.last, w.turn) = (w.n.saturating_add(1), now, now);
    }
}
/// Someone is about to show a password, which has not been looked at. Ok: it is their turn. An error: how long the next turn is away. Nobody
/// has that turn yet, so whoever goes away meanwhile takes it from nobody.
pub fn arrives(from: IpAddr, who: &str) -> Result<(), Duration> {
    lock().turn(named(from, who), true)
}
/// The same for a door with a thread for each: it waits there for the turn, behind those who came before for the same name. `own`: false if the
/// door counts by itself what comes for one name. An error: that would take too long, or too many wait.
pub fn here(from: IpAddr, who: &str, own: bool) -> Result<(), Duration> {
    let (key, until) = (named(from, who), Instant::now() + PATIENCE_HERE);
    let me = {
        let mut all = lock();
        let before = all.here.iter().filter(|w| w.0 == key).count();
        if before == 0 && all.turn(key, own).is_ok() {
            return Ok(());
        }
        if before >= MOST_HERE_EACH || all.here.len() >= MOST_HERE {
            return Err(Duration::from_secs(1));
        }
        all.next += 1;
        let me = (key, all.next);
        all.here.push(me);
        me
    };
    loop {
        let mut all = lock();
        let first = all.here.iter().find(|w| w.0 == key) == Some(&me);
        let r = if first { all.turn(key, own) } else { Err(Duration::from_millis(20)) };
        let left = r.err();
        if left.is_none_or(|d| Instant::now() + d > until) {
            all.here.retain(|w| *w != me);
            return left.map_or(Ok(()), Err);
        }
        drop(all);
        crate::base::waits::pause(left.unwrap_or_default());
    }
}
/// A password was looked at, and was right or wrong.
pub fn judged(from: IpAddr, who: &str, right: bool) {
    count(from, who, right, true);
}
/// The same where the door counts by itself what comes for one name.
pub fn judged_there(from: IpAddr, who: &str, right: bool) {
    count(from, who, right, false);
}
fn count(from: IpAddr, who: &str, right: bool, own: bool) {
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
    if own {
        all.count(named(from, who));
    }
    all.count((household(from), 0));
}
fn pause(n: u32, known: bool, crowded: bool) -> Duration {
    let (free, most) = (if crowded && !known { FREE_THERE } else { FREE }, if known { LONGEST_KNOWN } else { LONGEST });
    Duration::from_millis(n.checked_sub(free + 1).map_or(0, |over| (1000 << over.min(10)).min(most)))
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
        let all: Vec<u64> = [1, 10, 11, 12, 13, 14, 99, u32::MAX].map(|n| pause(n, false, false).as_millis() as u64).into();
        assert_eq!(all, [0, 0, 1000, 2000, 2000, 2000, 2000, 2000]);
        assert_eq!([2, 3, 4, 99].map(|n| pause(n, false, true).as_millis()), [0, 1000, 2000, 2000]);
        assert_eq!([10, 11, 99].map(|n| pause(n, true, true).as_millis()), [0, 700, 700]);
        let (a, b) = ("2001:db8:1:2:3::4".parse().unwrap(), "2001:db8:1:2:ffff::9".parse().unwrap());
        assert!(household(a) == household(b) && household(a) != household("2001:db8:1:3::4".parse().unwrap()));
        assert_eq!(household("::ffff:10.0.0.1".parse().unwrap()), "10.0.0.1".parse::<IpAddr>().unwrap());
    }
    #[test]
    fn each_name_waits_for_its_own() {
        let (at, other) = ("203.0.113.7".parse().unwrap(), "203.0.113.8".parse().unwrap());
        (0..FREE).for_each(|_| judged(at, "bob@admin", false));
        assert_eq!(arrives(at, "bob@admin"), Ok(()));
        (0..6).for_each(|_| judged(at, "bob@admin", false));
        // (who only asks takes no turn)
        (0..50).for_each(|_| assert!(arrives(at, "bob@admin").unwrap_err() <= Duration::from_millis(LONGEST)));
        assert_eq!((arrives(other, "bob@admin"), arrives(at, "ann@admin")), (Ok(()), Ok(())));
        // thousands of names that nobody has leave others there short turns, and a few mistakes are enough then
        judged(at, "eve@admin", true);
        (0..MANY - 16).for_each(|i| judged(at, &format!("x{i}@admin"), false));
        assert!(arrives(at, "ann@admin").unwrap_err() <= SHARED);
        (0..5000).for_each(|i| judged(at, &format!("x{i}@admin"), false));
        let wait = arrives(at, "ann@admin").unwrap_err();
        assert!(wait > SHARED && wait <= SHARED_LONG);
        let begun = Instant::now();
        (0..FREE_THERE).for_each(|_| {
            assert_eq!(here(at, "ann@admin", true), Ok(()));
            judged(at, "ann@admin", false);
        });
        assert_eq!(here(at, "ann@admin", true), Ok(()));
        assert!(begun.elapsed() >= 3 * SHARED_LONG);
        judged(at, "ann@admin", false);
        assert!(arrives(at, "ann@admin").unwrap_err() > SHARED_LONG);
        judged(at, "ann@admin", true);
        assert!(arrives(at, "ann@admin").is_ok());
        // who has signed in there has no part in those turns
        assert!((0..50).all(|_| arrives(at, "eve@admin").is_ok()));
    }
}
