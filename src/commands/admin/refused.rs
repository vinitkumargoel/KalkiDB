//! The log's lines about failed sign-ins, whichever door they came to. The first one of each user from each address is told at once, and the
//! others are counted and told once a minute: a guessing run must not fill the disk, nor hide that someone else is trying too.
use crate::base::report::say;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const AGAIN: Duration = Duration::from_secs(60);
/// Lines a second, and pairs of a user and an address that are remembered.
const LINES: u32 = 10;
const MOST: usize = 10_000;
/// The longest part of a name that is shown: anyone can send any name.
const NAME: usize = 200;

struct Seen {
    told: Instant,
    /// So many more since then.
    more: u64,
}
struct Told {
    of: HashMap<(String, String), Seen>,
    /// The lines of this second, and the failures that had no line and are in no count.
    lines: u32,
    hidden: u64,
    summed: Instant,
}
static TOLD: LazyLock<Mutex<Told>> = LazyLock::new(|| Mutex::new(Told { of: HashMap::new(), lines: 0, hidden: 0, summed: Instant::now() }));

/// Someone at `addr` was not let in as `who`. `door`: what they came to, if it is not the database's own port.
pub fn note(who: &str, addr: &str, door: &str, why: &str) {
    let who: String = who.chars().take(NAME).collect();
    let at = addr.parse::<SocketAddr>().map_or_else(|_| addr.to_string(), |a| a.ip().to_canonical().to_string());
    let mut t = TOLD.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = t.of.get_mut(&(who.clone(), at.clone())) {
        s.more += 1;
        return;
    }
    if t.lines >= LINES || t.of.len() >= MOST {
        t.hidden += 1;
        return;
    }
    t.lines += 1;
    let door = if door.is_empty() { String::new() } else { format!(" ({door})") };
    say('I', "ACCESS", &format!("sign-in failed for {who:?} from {addr}{door}: {why}"));
    t.of.insert((who, at), Seen { told: Instant::now(), more: 0 });
}
/// Once a second: tells what has been counted for a minute.
pub fn tick() {
    let mut t = TOLD.lock().unwrap_or_else(|e| e.into_inner());
    let t = &mut *t;
    t.lines = 0;
    let (lines, hidden) = (&mut t.lines, &mut t.hidden);
    t.of.retain(|(who, at), s| {
        if s.told.elapsed() < AGAIN {
            return true;
        }
        if s.more == 0 {
            return false;
        }
        if *lines < LINES {
            *lines += 1;
            say('I', "ACCESS", &format!("sign-in failed for {who:?} from {at}: {} more times within a minute", s.more));
        } else {
            *hidden += s.more;
        }
        *s = Seen { told: Instant::now(), more: 0 };
        true
    });
    if *hidden > 0 && t.summed.elapsed() >= AGAIN {
        say('W', "ACCESS", &format!("sign-in failed {hidden} more times, with many names or from many addresses"));
        (*hidden, t.summed) = (0, Instant::now());
    }
}
