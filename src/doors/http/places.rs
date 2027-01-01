//! What the requests of a key take while they run: places, bytes, and the cursors that they leave open.
use super::apps::App;
use crate::base::clock::now_ms;
use crate::base::work;
use crate::commands::cmd::Server;
use crate::doors::limits::Meter;
use crate::doors::web_server::lock;
use crate::types::bson::random_bytes;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hasher};
use std::sync::atomic::{AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Holds the largest document there can be, also with its binary fields as text.
pub(super) const MAX_BODY: usize = 24 << 20;
/// How much longer than its command a request may take, for what a time limit doesn't end: waiting for other members.
pub(super) const GRACE: Duration = Duration::from_secs(2);
/// How long a request waits when its key has as many running as it may, and how many of a key can. As many more may show what they want, if
/// they are short: the commit that the others wait for has to get in.
const QUEUE: Duration = Duration::from_secs(5);
const MOST_WAIT: i64 = 32;
const SHORT: usize = 64 << 10;
/// Open cursors of a key. One that nobody has used for so long ends when there are too many.
pub(super) const CURSORS: usize = 100;
/// The server keeps what it knows of a session for so long.
const KNOWN: Duration = Duration::from_secs(30 * 60);
const LEFT: Duration = Duration::from_secs(10);

/// The bytes that the cursors of a key hold together, and those of all keys: their commands, and what was sorted or grouped for them.
fn cursor_bytes() -> (usize, usize) {
    let all = work::machine() as usize;
    ((all / 64).clamp(32 << 20, 128 << 20), (all / 8).max(64 << 20))
}

/// Why a request has to come again, and after how many seconds.
pub(super) struct Full {
    pub why: String,
    pub secs: u64,
}
struct Cursor {
    bytes: usize,
    used: Instant,
    /// How many commands want more of it just now.
    busy: u32,
}
/// What is known of a key while the server runs.
#[derive(Default)]
struct Use {
    meter: Meter,
    calls: i64,
    last: Option<i64>,
    /// Requests that wait for a place, and those that only show what they want.
    waiting: i64,
    looking: i64,
    open: HashMap<i64, Cursor>,
    /// Bytes of its requests that are being read or answered.
    bytes: usize,
    /// Sessions of ours for its transactions that nobody uses now, and the last number that each had.
    idle: Vec<Session>,
    /// The sessions that it names itself, by what stands for them, and when it did so last.
    named: HashMap<u64, Instant>,
}
/// A session, and the number of its last transaction.
pub(super) type Session = ([u8; 16], i64);
#[derive(Clone, Copy, PartialEq)]
enum Spot {
    Runs,
    Waits,
    Looks,
}
impl Use {
    fn count(&mut self, s: Spot) -> &mut i64 {
        match s {
            Spot::Runs => &mut self.meter.running,
            Spot::Waits => &mut self.waiting,
            Spot::Looks => &mut self.looking,
        }
    }
    fn held(&self) -> usize {
        self.open.values().map(|c| c.bytes).sum()
    }
}
#[derive(Default)]
pub struct Places {
    /// By the user of each key.
    uses: Mutex<HashMap<[u8; 16], Use>>,
    /// Bytes of all requests that are being read or answered.
    held: AtomicUsize,
    /// Told when a place of a key is free again.
    free: Condvar,
}
/// The place of a request among those that its key may have at a time.
pub(super) struct Running {
    places: Arc<Places>,
    key: [u8; 16],
    spot: Spot,
}
impl Drop for Running {
    fn drop(&mut self) {
        self.places.with(self.key, |u| *u.count(self.spot) -= 1);
        self.places.free.notify_all();
    }
}
impl Running {
    /// Waits until the command may run, and says whether it had to. `inside`: it belongs to a transaction that is open. Commands that run may
    /// wait for what this one holds, so it waits for none of them.
    pub fn settle(&mut self, a: &App, inside: bool, there: &dyn Fn() -> bool) -> Result<bool, Full> {
        if self.spot == Spot::Runs || inside {
            return Ok(false);
        }
        let most = if self.spot == Spot::Waits { QUEUE.min(Duration::from_secs(a.seconds() as u64) + GRACE) } else { Duration::ZERO };
        let until = Instant::now() + most;
        let mut all = lock(&self.places.uses);
        loop {
            let u = all.entry(self.key).or_default();
            if u.meter.running < a.once() {
                *u.count(self.spot) -= 1;
                u.meter.running += 1;
                self.spot = Spot::Runs;
                return Ok(true);
            }
            if Instant::now() >= until || !there() {
                // it didn't run
                u.meter.give_back();
                u.calls -= 1;
                return Err(all_run(a));
            }
            all = self.places.free.wait_timeout(all, Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}
fn all_run(a: &App) -> Full {
    Full { why: format!("This key can have {} commands running at a time.", a.once()), secs: 1 }
}
/// Room for the bytes of a request and its answer, until that is sent.
pub(super) struct Room {
    places: Arc<Places>,
    key: [u8; 16],
    bytes: usize,
}
impl Room {
    /// Takes so many bytes more, if there are that many beside those of others: large ones must not fill the memory together. One key can't
    /// have most of it, and the last part is for what is short.
    pub fn more(&mut self, n: usize) -> bool {
        self.bytes += n;
        let all = self.places.held.fetch_add(n, SeqCst) + n;
        let own = self.places.with(self.key, |u| {
            u.bytes += n;
            u.bytes
        });
        let most = (work::machine() / 8).max(2 * MAX_BODY as u64) as usize;
        let (whole, each) = if self.bytes <= SHORT { (most, most) } else { (most / 8 * 7, (most / 4).max(MAX_BODY + MAX_BODY / 2)) };
        all <= whole && own <= each || all == self.bytes
    }
}
impl Drop for Room {
    fn drop(&mut self) {
        self.places.held.fetch_sub(self.bytes, SeqCst);
        self.places.with(self.key, |u| u.bytes -= self.bytes);
    }
}
impl Places {
    fn with<T>(&self, key: [u8; 16], f: impl FnOnce(&mut Use) -> T) -> T {
        f(lock(&self.uses).entry(key).or_default())
    }
    /// How many commands there were with this key since the server started, and when the last one was.
    pub(super) fn used(&self, key: [u8; 16]) -> (i64, Option<i64>) {
        lock(&self.uses).get(&key).map_or((0, None), |u| (u.calls, u.last))
    }
    /// Is the log to hear that this key was turned away?
    pub(super) fn tells(&self, key: [u8; 16]) -> bool {
        self.with(key, |u| u.meter.tells())
    }
    /// Counts one more command, if there is a place for it or one to wait at. `size`: the bytes of its body, if it has said so.
    pub(super) fn begin(self: &Arc<Places>, a: &App, size: Option<usize>) -> Result<Running, Full> {
        self.with(a.key.user, |u| {
            u.meter.refill(a.minute());
            if let Some(secs) = u.meter.wait_for(1, a.minute()) {
                return Err(Full { why: format!("This key has used up its {} commands a minute.", a.minute()), secs });
            }
            let most = a.once().min(MOST_WAIT);
            let spot = match () {
                _ if u.meter.running < a.once() => Spot::Runs,
                _ if u.waiting < most => Spot::Waits,
                _ if u.looking < most && size.is_some_and(|n| n <= SHORT) => Spot::Looks,
                _ => return Err(all_run(a)),
            };
            u.meter.spend(1);
            u.calls += 1;
            u.last = Some(now_ms());
            *u.count(spot) += 1;
            Ok(Running { places: self.clone(), key: a.key.user, spot })
        })
    }
    /// Counts so many commands more of a request that is running.
    pub(super) fn more(&self, a: &App, n: usize) -> Result<(), Full> {
        self.with(a.key.user, |u| {
            if let Some(secs) = u.meter.wait_for(n, a.minute()) {
                return Err(Full { why: format!("This key may send {} commands a minute, and has fewer than {} left.", a.minute(), n + 1), secs });
            }
            u.meter.spend(n);
            u.calls += n as i64;
            Ok(())
        })
    }
    pub(super) fn room(self: &Arc<Places>, a: &App) -> Room {
        Room { places: self.clone(), key: a.key.user, bytes: 0 }
    }

    // ---- sessions ----

    /// A session for a transaction of ours. The server keeps each for half an hour, so they are used again.
    pub(super) fn session(&self, a: &App) -> Session {
        self.with(a.key.user, |u| u.idle.pop()).unwrap_or_else(|| (random_bytes(), 0))
    }
    pub(super) fn session_done(&self, a: &App, s: Session) {
        self.with(a.key.user, |u| {
            if (u.idle.len() as i64) < a.once() {
                u.idle.push(s)
            }
        });
    }
    /// A command names this session. False: the key has named so many others lately that the server would have no place for those of
    /// anybody else soon. `most`: how many there is place for in all.
    pub(super) fn names(&self, a: &App, id: &[u8], most: usize) -> bool {
        let mut h = DefaultHasher::new();
        h.write(id);
        let (id, now) = (h.finish(), Instant::now());
        self.with(a.key.user, |u| {
            let most = (most / 8).clamp(16, 20_000);
            if !u.named.contains_key(&id) && u.named.len() >= most {
                u.named.retain(|_, t| now.duration_since(*t) < KNOWN);
                if u.named.len() >= most {
                    return false;
                }
            }
            u.named.insert(id, now);
            true
        })
    }

    // ---- cursors ----

    /// A command wants more of this cursor from now on.
    pub(super) fn cursor_wanted(&self, a: &App, id: i64) {
        self.with(a.key.user, |u| u.open.get_mut(&id).into_iter().for_each(|c| (c.used, c.busy) = (Instant::now(), c.busy + 1)));
    }
    pub(super) fn cursor_left(&self, a: &App, id: i64) {
        self.with(a.key.user, |u| u.open.get_mut(&id).into_iter().for_each(|c| c.busy = c.busy.saturating_sub(1)));
    }
    /// Keeps an open cursor in mind, which holds so many bytes more than before, and says which ones have to end for it: those of this
    /// key that were used least recently. `may`: it can be this one itself, if the others are all in use.
    pub(super) fn cursor_opened(&self, srv: &Server, a: &App, id: i64, more: isize, may: bool) -> Vec<i64> {
        let mut uses = lock(&self.uses);
        let (one, all) = cursor_bytes();
        let c = uses.entry(a.key.user).or_default().open.entry(id).or_insert(Cursor { bytes: 0, used: Instant::now(), busy: 0 });
        (c.bytes, c.used) = (c.bytes.saturating_add_signed(more), Instant::now());
        if uses.values().map(Use::held).sum::<usize>() > all || uses.get(&a.key.user).is_some_and(|u| u.open.len() > CURSORS || u.held() > one) {
            // some ended without a word (one that is in use is not in the list)
            let all = srv.cursors.lock().unwrap_or_else(|e| e.into_inner());
            uses.values_mut().for_each(|u| u.open.retain(|id, c| c.busy > 0 || all.contains_key(id)));
        }
        let others = uses.iter().filter(|u| *u.0 != a.key.user).map(|u| u.1.held()).sum::<usize>();
        let u = uses.entry(a.key.user).or_default();
        let over = |u: &Use| u.open.len() > CURSORS || u.open.len() > 1 && (u.held() > one || u.held() + others > all);
        let mut end = vec![];
        while over(u) {
            let Some((old, c)) = u.open.iter().filter(|c| *c.0 != id).min_by_key(|c| (c.1.busy > 0, c.1.used)) else { break };
            let old = if may && (c.busy > 0 || c.used.elapsed() < LEFT) { id } else { *old };
            u.open.remove(&old);
            end.push(old);
            if old == id {
                break;
            }
        }
        end
    }
}
