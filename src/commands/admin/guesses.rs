//! Wrong passwords by address and name. Whoever sends many has to wait before the next one is even looked at: if only the refusal came late,
//! many connections at a time would get round the wait, and a quick answer would tell which password was right. Each name has a turn of its own,
//! whether there is such a user or not, so that those who guess at one name, or at thousands that don't exist, take no turn from anyone else at
//! the same address. All they do together is that a name there has fewer tries that cost nothing. Nobody elsewhere notices.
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
/// The longest pause between two in seconds, for most names and for a user who has signed in from there within LATELY. Not more: someone at the
/// same address may send wrong ones for this very name, and who has the right one waits with them.
const LONGEST: u64 = 5;
const LONGEST_KNOWN: u64 = 1;
const LATELY: Duration = Duration::from_secs(24 * 3600);
/// Nobody waits longer than this for their turn. Programs give up after 20 to 30 seconds.
pub const PATIENCE: Duration = Duration::from_secs(20);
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
}
/// Someone is about to show a password, which has not been looked at. Ok: it is their turn. An error: how long the next turn is away. Nobody
/// has that turn yet, so whoever goes away meanwhile takes it from nobody.
pub fn arrives(from: IpAddr, who: &str) -> Result<(), Duration> {
    let mut all = lock();
    let key = named(from, who);
    let Some(w) = all.of_late(&key) else { return Ok(()) };
    let known = all.good.get(&key).is_some_and(|t| t.elapsed() < LATELY);
    let crowded = all.of_late(&(key.0, 0)).is_some_and(|w| w.n >= MANY);
    let pause = pause(w.n, known, crowded);
    if pause.is_zero() {
        return Ok(());
    }
    let left = (w.turn + pause).saturating_duration_since(Instant::now());
    if !left.is_zero() {
        return Err(left);
    }
    all.wrong.get_mut(&key).unwrap().turn = Instant::now();
    Ok(())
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
    for key in [named(from, who), (household(from), 0)] {
        let w = all.wrong.entry(key).or_insert(Wrong { n: 0, last: now, turn: now });
        if w.last.elapsed() >= WHILE {
            w.n = 0;
        }
        (w.n, w.last, w.turn) = (w.n.saturating_add(1), now, now);
    }
}
fn pause(n: u32, known: bool, crowded: bool) -> Duration {
    let (free, most) = (if crowded && !known { FREE_THERE } else { FREE }, if known { LONGEST_KNOWN } else { LONGEST });
    Duration::from_secs(n.checked_sub(free + 1).map_or(0, |over| (1 << over.min(10)).min(most)))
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
        let all: Vec<u64> = [1, 10, 11, 12, 13, 14, 99, u32::MAX].map(|n| pause(n, false, false).as_secs()).into();
        assert_eq!(all, [0, 0, 1, 2, 4, 5, 5, 5]);
        assert_eq!([2, 3, 4, 99].map(|n| pause(n, false, true).as_secs()), [0, 1, 2, 5]);
        assert_eq!([10, 11, 99].map(|n| pause(n, true, true).as_secs()), [0, 1, 1]);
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
        (0..50).for_each(|_| assert!(arrives(at, "bob@admin").unwrap_err() <= Duration::from_secs(LONGEST)));
        assert_eq!((arrives(other, "bob@admin"), arrives(at, "ann@admin")), (Ok(()), Ok(())));
        // thousands of names that nobody has are no trouble for others there, but a few mistakes are enough then
        (0..5000).for_each(|i| judged(at, &format!("x{i}@admin"), false));
        (0..FREE_THERE).for_each(|_| {
            assert_eq!(arrives(at, "ann@admin"), Ok(()));
            judged(at, "ann@admin", false);
        });
        assert_eq!(arrives(at, "ann@admin"), Ok(()));
        judged(at, "ann@admin", false);
        assert!(arrives(at, "ann@admin").is_err());
        judged(at, "ann@admin", true);
        assert!(arrives(at, "ann@admin").is_ok());
    }
}
