//! Wrong passwords by address. Whoever sends many has to wait for each next refusal, and nobody else notices: a right password is taken
//! at once from everywhere, and no name is ever locked, or anyone could lock out anyone.
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// So many within WHILE cost nothing: people mistype, and programs have several connections.
const FREE: u32 = 10;
const WHILE: Duration = Duration::from_secs(60);
const LONGEST: u64 = 30;
/// So many wrong ones on one connection, and it is closed.
pub const EACH: u32 = 5;
/// Addresses that are remembered.
const MOST: usize = 100_000;

/// How many came from an address, and when the last one did.
static WRONG: Mutex<Option<HashMap<IpAddr, (u32, Instant)>>> = Mutex::new(None);

/// Notes a wrong password. How long its sender has to wait for the answer.
pub fn wrong(from: IpAddr) -> Duration {
    let mut all = WRONG.lock().unwrap_or_else(|e| e.into_inner());
    let all = all.get_or_insert_default();
    if all.len() >= MOST {
        all.retain(|_, w| w.1.elapsed() < WHILE);
        if all.len() >= MOST {
            all.clear();
        }
    }
    let w = all.entry(household(from)).or_insert((0, Instant::now()));
    if w.1.elapsed() >= WHILE {
        w.0 = 0;
    }
    *w = (w.0.saturating_add(1), Instant::now());
    pause(w.0)
}
/// How long this address still has to wait, for a door that says so instead of letting it wait there.
pub fn waits(from: IpAddr) -> Option<Duration> {
    let all = WRONG.lock().unwrap_or_else(|e| e.into_inner());
    let (n, last) = *all.as_ref()?.get(&household(from))?;
    pause(n).checked_sub(last.elapsed()).filter(|d| !d.is_zero())
}
fn pause(n: u32) -> Duration {
    Duration::from_secs(n.checked_sub(FREE + 1).map_or(0, |over| (1 << over.min(10)).min(LONGEST)))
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
        let all: Vec<u64> = [1, 10, 11, 12, 13, 14, 15, 16, 17, 99, u32::MAX].map(|n| pause(n).as_secs()).into();
        assert_eq!(all, [0, 0, 1, 2, 4, 8, 16, 30, 30, 30, 30]);
        let (a, b) = ("2001:db8:1:2:3::4".parse().unwrap(), "2001:db8:1:2:ffff::9".parse().unwrap());
        assert!(household(a) == household(b) && household(a) != household("2001:db8:1:3::4".parse().unwrap()));
        assert_eq!(household("::ffff:10.0.0.1".parse().unwrap()), "10.0.0.1".parse::<IpAddr>().unwrap());
    }
}
