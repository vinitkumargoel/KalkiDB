//! Locked files: versions that nobody can delete before a date, or for as long as they are held. Everything that ends a version for good comes
//! through versions.rs, and asks here while it holds the key and just before the write that decides. So it makes no difference who asks: S3, the
//! dashboard, a rule, or whatever comes later. Who says nothing of a lock is refused.
//!
//! Only a bucket that has locks (`locks` in its document) can have locked files. It keeps versions, and neither can be switched off again: a
//! file that is replaced or deleted stays as an old version, with its lock.
use super::list::gate;
use super::{Card, Files, Keep};
use crate::base::clock::{Steady, civil, now_ms};
use crate::base::err::*;
use crate::doors::web_server::lock;
use crate::types::bson::*;
use crate::types::date::{DAY, days};
use std::borrow::Cow;
use std::sync::{Mutex, PoisonError, RwLockReadGuard};
use std::time::{Duration, Instant};

/// The code of the error that a version is locked.
pub const LOCKED: i32 = 8003;
/// The bucket has no locks, so no file in it can get one.
pub const NO_LOCKS: i32 = 8004;
/// The bucket has to keep versions to have locks, and as long as it has them.
pub const NEEDS_VERSIONS: i32 = 8005;

/// The field of a bucket, and that of a card.
const SETTING: &str = "locks";
pub(super) const FIELD: &str = "lock";
/// The longest that a bucket can lock new files for, as in S3.
const MOST_DAYS: i64 = 36_500;
const MOST_YEARS: i64 = 100;

/// How firmly a file is locked until its date.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    /// Who has the right to, and says so, can end the lock before.
    Governance,
    /// Nobody can.
    Compliance,
}
impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Governance => "governance",
            Mode::Compliance => "compliance",
        }
    }
    pub fn named(s: &str) -> Option<Mode> {
        [Mode::Governance, Mode::Compliance].into_iter().find(|m| m.name() == s)
    }
}
/// What keeps a version from being deleted.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Lock {
    /// It stays until this time, in milliseconds. A time that has passed stays here, and means nothing any more.
    pub until: Option<(Mode, i64)>,
    /// It is held: it stays until someone takes that away, whatever the date says.
    pub held: bool,
}
impl Lock {
    pub fn is_none(&self) -> bool {
        *self == Lock::default()
    }
    pub(super) fn write(&self) -> Vec<u8> {
        doc(|o| {
            if let Some((mode, until)) = self.until {
                o.str("mode", mode.name());
                o.date("until", until);
            }
            if self.held {
                o.bool("held", true);
            }
        })
    }
    /// From a card. None: it says something that can't be read, so nobody knows what is locked.
    pub(super) fn of(card: &[u8]) -> Option<Lock> {
        let Some(l) = get(card, FIELD.as_bytes()) else { return Some(Lock::default()) };
        if l.t != DOC {
            return None;
        }
        let until = match (get(l.v, b"mode"), get(l.v, b"until")) {
            (None, None) => None,
            (Some(m), Some(u)) if u.t == DATE => Some((Mode::named(m.as_str()?)?, u.millis())),
            _ => return None,
        };
        let held = match get(l.v, b"held") {
            None => false,
            Some(h) if h.t == BOOL => h.truthy(),
            Some(_) => return None,
        };
        Some(Lock { until, held })
    }
    /// Until when nobody can delete it at this time, and how firmly. None: the date has passed, or there is none.
    fn still(&self, now: i64) -> Option<(Mode, i64)> {
        self.until.filter(|u| u.1 > now)
    }
    /// Is it locked now?
    pub fn is_on(&self) -> bool {
        self.held || self.until.is_some() && self.still(now()).is_some()
    }
    /// An error with LOCKED if a version with this lock can't be deleted now. `past`: whoever asks may end a lock of the mode governance, and
    /// has said that he means to.
    fn check(&self, past: bool, now: i64) -> Res<()> {
        if self.held {
            return err(LOCKED, "This version is on legal hold. It can't be deleted before the hold is taken off.");
        }
        match self.still(now) {
            None => Ok(()),
            Some((Mode::Governance, _)) if past => Ok(()),
            Some((Mode::Governance, t)) => err(LOCKED, format!("This version is locked until {}.", shown(t))),
            Some((Mode::Compliance, t)) => err(LOCKED, format!("This version is locked until {}, and nobody can end that before.", shown(t))),
        }
    }
    /// May this be the lock from now on? `past`: as above.
    fn check_next(&self, to: Option<(Mode, i64)>, past: bool, now: i64) -> Res<()> {
        if to.is_some_and(|t| t.1 <= now) {
            return bad("A file can only be locked until a time that is still to come.");
        }
        let Some((mode, t)) = self.still(now) else { return Ok(()) };
        // (longer, or more firmly, is for everyone who may lock files at all)
        if to.is_some_and(|(m, u)| u >= t && (m == mode || m == Mode::Compliance)) || mode == Mode::Governance && past {
            return Ok(());
        }
        let why = if mode == Mode::Compliance { "Nobody can end that before, but it can be made longer" } else { "It can be made longer. To end it before takes the right to pass by such locks, and the word that this is meant" };
        err(LOCKED, format!("This version is locked until {}. {why}.", shown(t)))
    }
}
fn shown(ms: i64) -> String {
    crate::base::clock::iso(ms).replace("+00:00", "Z")
}
/// An error with LOCKED if this version can't be deleted now.
pub(super) fn check(card: &Card, past: bool) -> Res<()> {
    // (most files have none, and need no clock)
    if card.lock.is_none() { Ok(()) } else { card.lock.check(past, now()) }
}

// ---- the setting of a bucket ----

/// For how long new files are locked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Span {
    Days(i64),
    Years(i64),
}
impl Span {
    /// The end of it, if it begins at this time.
    fn after(self, ms: i64) -> i64 {
        match self {
            Span::Days(n) => ms + n * DAY,
            Span::Years(n) => {
                let ((y, m, d), clock) = (civil(ms.div_euclid(DAY)), ms.rem_euclid(DAY));
                days(y + n, m, d) * DAY + clock
            }
        }
    }
}
/// How a bucket locks its files.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Locks {
    /// What each new file gets that doesn't say itself until when it is locked.
    pub usual: Option<(Mode, Span)>,
}
/// Can files of this bucket be locked?
pub fn has(bucket: &[u8]) -> bool {
    get(bucket, SETTING.as_bytes()).is_some()
}
impl Locks {
    /// From the document of a bucket. None: it has no locks.
    pub fn of(bucket: &[u8]) -> Res<Option<Locks>> {
        get(bucket, SETTING.as_bytes()).map(|e| Locks::read(&e)).transpose()
    }
    /// As it is kept: {}, or {mode, days} or {mode, years}.
    pub fn read(e: &El) -> Res<Locks> {
        let wrong = || fault(BAD_VALUE, "How this bucket locks new files can't be read.");
        if e.t != DOC {
            return Err(wrong());
        }
        if is_empty(e.v) {
            return Ok(Locks::default());
        }
        let mode = opt_str(e.v, "mode").and_then(Mode::named).ok_or_else(wrong)?;
        let n = |k: &str| get(e.v, k.as_bytes()).and_then(|n| n.as_i64());
        let span = match (n("days"), n("years")) {
            (Some(n), None) => Span::Days(n),
            (None, Some(n)) => Span::Years(n),
            _ => return Err(wrong()),
        };
        if iter(e.v).count() != 2 {
            return Err(wrong());
        }
        Ok(Locks { usual: Some((mode, span)) })
    }
    fn write(&self) -> Vec<u8> {
        doc(|o| {
            if let Some((mode, span)) = self.usual {
                o.str("mode", mode.name());
                match span {
                    Span::Days(n) => o.i64("days", n),
                    Span::Years(n) => o.i64("years", n),
                }
            }
        })
    }
    pub fn check(&self) -> Res<()> {
        match self.usual {
            Some((_, Span::Days(n))) if !(1..=MOST_DAYS).contains(&n) => bad(format!("New files can be locked for 1 to {MOST_DAYS} days.")),
            Some((_, Span::Years(n))) if !(1..=MOST_YEARS).contains(&n) => bad(format!("New files can be locked for 1 to {MOST_YEARS} years.")),
            _ => Ok(()),
        }
    }
}
/// The field with which a bucket is made that has locks from the beginning.
pub(super) fn put_new(o: &mut Vec<u8>) {
    o.doc(SETTING, &Locks::default().write());
}
/// An error with NO_LOCKS if this card has a lock and its bucket doesn't have any.
pub fn fits(bucket: &[u8], card: &Card) -> Res<()> {
    if card.lock.is_none() || has(bucket) { Ok(()) } else { err(NO_LOCKS, "This bucket has no locked files. Switch them on in its settings first.") }
}

impl Files {
    /// Lets the files of a bucket be locked from now on, and says how new ones are. There is no way back from the first of these. False: there
    /// is no such bucket.
    pub fn set_locks(&mut self, bucket: &str, to: &Locks) -> Res<bool> {
        to.check()?;
        // (whoever pauses versions has it too: see set_versions)
        let _alone = gate(bucket).write().unwrap_or_else(PoisonError::into_inner);
        let Some(b) = self.bucket(bucket)? else { return Ok(false) };
        if Keep::of(&b) != Keep::On {
            return err(NEEDS_VERSIONS, "Files can only be locked in a bucket that keeps versions. Switch versions on first.");
        }
        self.set_bucket(bucket, SETTING, Some(V::own(DOC, to.write())))
    }
    /// The bucket of a card that is about to be stored, held as `enter_bucket` does it, and the card as it is to be written: with the lock that
    /// its bucket gives to new files, if it says nothing itself.
    pub(super) fn enter_to_put<'c>(&mut self, card: &'c Card) -> Res<(RwLockReadGuard<'static, ()>, Keep, Cow<'c, Card>)> {
        let (held, b) = self.enter(&card.bucket)?;
        let keep = Keep::of(&b);
        if keep != Keep::Never {
            self.versions_there()?;
        }
        fits(&b, card)?;
        let usual = Locks::of(&b)?.and_then(|l| l.usual).filter(|_| card.lock.until.is_none());
        Ok((held, keep, match usual {
            // (if the clock was set, the later of both times counts)
            Some((mode, span)) => Cow::Owned(Card { lock: Lock { until: Some((mode, span.after(now_ms().max(now())))), ..card.lock }, ..card.clone() }),
            None => Cow::Borrowed(card),
        }))
    }
    /// Locks a version until a time, or without `to` ends that. `v`: None stands for the file that is there now. `past`: see `Lock::check`. Gives
    /// the card as it is then. None: there is no such version, or it is a mark. Errors: LOCKED, NO_LOCKS, and BAD_VALUE for a time that has passed.
    pub fn lock_until(&mut self, bucket: &str, key: &str, v: Option<&str>, to: Option<(Mode, i64)>, past: bool) -> Res<Option<Card>> {
        self.relock(bucket, key, v, |l| l.check_next(to, past, now()).map(|()| Lock { until: to, ..*l }))
    }
    /// Holds a version, so that it can't be deleted whatever its date says, or ends that.
    pub fn hold_version(&mut self, bucket: &str, key: &str, v: Option<&str>, held: bool) -> Res<Option<Card>> {
        self.relock(bucket, key, v, |l| Ok(Lock { held, ..*l }))
    }
    fn relock(&mut self, bucket: &str, key: &str, v: Option<&str>, to: impl Fn(&Lock) -> Res<Lock>) -> Res<Option<Card>> {
        let b = self.bucket(bucket)?.ok_or_else(|| fault(NS_NOT_FOUND, "there is no bucket with this name"))?;
        if !has(&b) {
            return err(NO_LOCKS, "This bucket has no locked files. Switch them on in its settings first.");
        }
        self.change_card(bucket, key, v, &mut |c| Ok(Card { lock: to(&c.lock)?, ..c.clone() }))
    }
}

// ---- the time ----

/// A clock that is set ahead ends no lock for a day, in which somebody can see it. It is ahead if it is by so many milliseconds.
const JUMP: i64 = 60_000;
const WAITS: Duration = Duration::from_secs(86_400);
static CLOCK: Mutex<Option<Steady>> = Mutex::new(None);
/// The time that ends locks. Asked for every second by tend.rs, so that it knows of a jump soon.
pub(super) fn now() -> i64 {
    let (at, wall) = (Instant::now(), now_ms());
    let waits = if super::tend::hurries() { Duration::from_secs(8) } else { WAITS };
    lock(&CLOCK).get_or_insert(Steady::new(at, wall, JUMP)).tell(at, wall, waits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Mode::*;
    const T: i64 = 20_000 * DAY;
    fn until(mode: Mode, t: i64) -> Lock {
        Lock { until: Some((mode, t)), held: false }
    }
    #[test]
    fn what_can_be_deleted() {
        let ok = |l: Lock, past: bool| l.check(past, T).is_ok();
        assert!(ok(Lock::default(), false) && ok(until(Compliance, T), false));
        assert!(!ok(until(Governance, T + 1), false) && ok(until(Governance, T + 1), true));
        assert!(!ok(until(Compliance, T + 1), true));
        for l in [Lock::default(), until(Governance, T - 1)] {
            assert!(!ok(Lock { held: true, ..l }, true));
        }
    }
    #[test]
    fn locks_only_grow() {
        let ok = |l: Lock, to: Option<(Mode, i64)>, past: bool| l.check_next(to, past, T).is_ok();
        let (c, g) = (until(Compliance, T + 9), until(Governance, T + 9));
        assert!(ok(c, Some((Compliance, T + 9)), false) && ok(c, Some((Compliance, T + 10)), false));
        for to in [None, Some((Compliance, T + 8)), Some((Governance, T + 10)), Some((Governance, T + 9))] {
            assert!(!ok(c, to, false) && !ok(c, to, true), "{to:?}");
        }
        assert!(ok(g, Some((Governance, T + 9)), false) && ok(g, Some((Compliance, T + 9)), false));
        for to in [None, Some((Governance, T + 8)), Some((Compliance, T + 8))] {
            assert!(!ok(g, to, false) && ok(g, to, true), "{to:?}");
        }
        // one that has ended, and a time that has passed
        assert!(ok(until(Compliance, T), None, false) && ok(until(Compliance, T), Some((Governance, T + 1)), false));
        assert!(!ok(Lock::default(), Some((Governance, T)), true));
    }
    #[test]
    fn they_come_back() {
        for l in [Lock::default(), until(Compliance, 5), Lock { held: true, ..until(Governance, T) }, Lock { held: true, until: None }] {
            assert_eq!(Lock::of(&doc(|o| o.doc(FIELD, &l.write()))), Some(l));
        }
        assert_eq!(Lock::of(EMPTY), Some(Lock::default()));
        // what can't be read must not pass for no lock
        for wrong in [doc(|o| o.str("mode", "governance")), doc(|o| o.i32("held", 1)), doc(|o| {
            o.str("mode", "x");
            o.date("until", 5);
        })] {
            assert_eq!(Lock::of(&doc(|o| o.doc(FIELD, &wrong))), None);
        }
        for usual in [None, Some((Governance, Span::Days(30))), Some((Compliance, Span::Years(7)))] {
            let l = Locks { usual };
            assert_eq!(Locks::of(&doc(|o| o.doc(SETTING, &l.write()))).unwrap(), Some(l));
        }
        assert!(Locks::of(EMPTY).unwrap().is_none() && Locks::of(&doc(|o| o.i32(SETTING, 1))).is_err() && Locks::of(&doc(|o| o.doc(SETTING, &doc(|o| o.i64("days", 1))))).is_err());
        let of = |span| Locks { usual: Some((Governance, span)) }.check().is_ok();
        assert!(of(Span::Days(1)) && of(Span::Years(100)) && !of(Span::Days(0)) && !of(Span::Days(36_501)) && !of(Span::Years(-1)));
    }
    #[test]
    fn a_year_is_one_of_the_calendar() {
        let noon = |y, m, d| days(y, m, d) * DAY + DAY / 2;
        assert_eq!(Span::Years(1).after(noon(2026, 12, 31)), noon(2027, 12, 31));
        assert_eq!(Span::Years(1).after(noon(2028, 2, 29)), noon(2029, 3, 1));
        assert_eq!(Span::Days(2).after(5), 5 + 2 * DAY);
    }
    #[test]
    fn a_clock_set_ahead_ends_nothing_for_a_day() {
        let (start, s) = (Instant::now(), Duration::from_secs);
        let mut c = Steady::new(start, T, JUMP);
        assert_eq!(c.tell(start + s(10), T + 10_500, WAITS), T + 10_500);
        // a year ahead, and it stays so
        let far = T + 365 * DAY;
        assert_eq!(c.tell(start + s(20), far, WAITS), T + 20_000);
        assert_eq!(c.tell(start + s(86_000), far + 85_980_000, WAITS), T + 86_000_000);
        assert_eq!(c.tell(start + s(86_500), far + 86_480_000, WAITS), far + 86_480_000);
        // back again, which counts at once, and ahead once more
        assert_eq!(c.tell(start + s(86_510), T, WAITS), T);
        assert_eq!(c.tell(start + s(86_520), far, WAITS), T + 10_000);
        // it was right after all
        assert_eq!(c.tell(start + s(86_530), T + 20_000, WAITS), T + 20_000);
    }
    #[test]
    fn many_small_steps_ahead_are_a_large_one() {
        let (start, s) = (Instant::now(), Duration::from_secs);
        let mut c = Steady::new(start, T, JUMP);
        // 50 seconds more with each that passes
        for n in 1..1000 {
            let t = c.tell(start + s(n), T + n as i64 * 51_000, WAITS);
            assert!(t <= T + n as i64 * 1000 + JUMP + 1000, "{n}: {}", t - T);
        }
        // one that gains a little is no such thing
        let mut c = Steady::new(start, T, JUMP);
        for n in 1..300 {
            let wall = T + n * 3_600_000 + n * 1000;
            assert_eq!(c.tell(start + s(n as u64 * 3600), wall, WAITS), wall);
        }
        // one that has been right for a year has no more of a lead than one that has just begun
        let mut c = Steady::new(start, T, JUMP);
        for n in 1..=365 * 24 {
            c.tell(start + s(n * 3600), T + n as i64 * 3_600_000, WAITS);
        }
        let (year, now) = (s(365 * 86_400), T + 365 * DAY);
        assert_eq!(c.tell(start + year + s(1), now + 7 * 3_600_000, WAITS), now + 1000);
        assert_eq!(c.tell(start + year + s(2), now + 2 * JUMP, WAITS), now + 2000);
        // nor does one get further by going back a little in between
        let mut c = Steady::new(start, T, JUMP);
        for n in 1..1000 {
            let t = c.tell(start + s(n * 11), T + n as i64 * 61_000 - (n % 2) as i64 * 100, WAITS);
            assert!(t <= T + n as i64 * 11_000 + JUMP + 1000, "{n}: {}", t - T);
        }
        // what was ahead for a while, and then went further, waits anew
        let mut c = Steady::new(start, T, JUMP);
        assert_eq!(c.tell(start + s(10), T + DAY, WAITS), T + 10_000);
        assert_eq!(c.tell(start + s(86_000), T + 400 * DAY, WAITS), T + 86_000_000);
        assert_eq!(c.tell(start + s(86_500), T + 400 * DAY + 500_000, WAITS), T + 86_500_000);
    }
}
