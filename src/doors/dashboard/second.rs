//! The second step of a sign-in: a code of six digits from an app on the person's phone (TOTP, RFC 6238), or one of ten codes that
//! stand in for it once each. It is for the dashboard: drivers and the shell have no way to ask for a code.
use crate::base::hash::{hex, sha256};
use crate::commands::cmd::Server;
use crate::commands::users::{may_follow, note_step, put_steps, used_steps};
use crate::doors::run::{self, Known};
use crate::doors::web_server::{Peer, lock};
use crate::storage::people::User;
use crate::types::bson::*;
use aws_lc_rs::{constant_time, hmac};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The seconds that a code holds for, and how many before and after now are taken too, for a phone whose clock is off.
const STEP: u64 = 30;
const AROUND: u64 = 1;
/// How long a secret waits for its first code.
const WAITS: Duration = Duration::from_secs(600);
/// So many wrong codes of one user, whatever address they come from, and it has to wait. Only who knows the password gets this far.
const TRIES: u32 = 10;
const PAUSE: Duration = Duration::from_secs(900);
/// How many codes there are for when the phone is gone.
const SPARE: usize = 10;
const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

fn base32(b: &[u8]) -> String {
    let (mut o, mut x, mut n) = (String::new(), 0u32, 0);
    for &c in b {
        x = (x << 8 | c as u32) & 0xFFFF;
        n += 8;
        while n >= 5 {
            n -= 5;
            o.push(BASE32[(x >> n & 31) as usize] as char);
        }
    }
    if n > 0 {
        o.push(BASE32[(x << (5 - n) & 31) as usize] as char);
    }
    o
}
/// The six digits of one step.
fn code(secret: &[u8], step: u64) -> u32 {
    let sum = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret), &step.to_be_bytes());
    let s = sum.as_ref();
    let at = (s[s.len() - 1] & 15) as usize;
    (u32::from_be_bytes([s[at], s[at + 1], s[at + 2], s[at + 3]]) & 0x7FFF_FFFF) % 1_000_000
}
/// The step whose code this is, if it is one of the steps around now.
fn step_of(secret: &[u8], typed: &str, now: u64) -> Option<u64> {
    if typed.len() != 6 || !typed.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let now = now / STEP;
    (now.saturating_sub(AROUND)..=now + AROUND).find(|&s| constant_time::verify_slices_are_equal(format!("{:06}", code(secret, s)).as_bytes(), typed.as_bytes()).is_ok())
}
fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
/// As it is typed: without the spaces and dashes that make it easy to read.
fn plain(typed: &str) -> String {
    typed.chars().filter(|c| !c.is_whitespace() && *c != '-').collect::<String>().to_ascii_uppercase()
}
fn kept(spare: &str) -> String {
    hex(&sha256(plain(spare).as_bytes()))
}

/// The secret in what is kept with a user. Nothing, if they have no second step.
pub(super) fn secret(kept: &[u8]) -> Vec<u8> {
    if kept.is_empty() {
        return vec![];
    }
    get(kept, b"secret").filter(|s| s.t == BIN && s.v.len() > 5).map(|s| s.v[5..].to_vec()).unwrap_or_default()
}
/// What is kept with a user who has the second step.
#[derive(Clone)]
pub(super) struct TwoStep {
    secret: Vec<u8>,
    /// The SHA-256 of each spare code that has not been used.
    spare: Vec<String>,
    /// The steps of the last codes that were used, here or at another member.
    used: Vec<i64>,
}
impl TwoStep {
    pub fn of(u: &User) -> Option<TwoStep> {
        let d = &u.two_step[..];
        if d.is_empty() {
            return None;
        }
        Some(TwoStep { secret: secret(d), spare: get(d, b"spare").iter().flat_map(|l| l.items()).filter_map(|c| c.as_str().map(String::from)).collect(), used: used_steps(d) })
    }
    pub fn spare_left(&self) -> usize {
        self.spare.len()
    }
    /// What is kept. `told`: what the change log says of it.
    fn doc(&self, told: &str) -> Vec<u8> {
        doc(|o| {
            o.bin("secret", 0, &self.secret);
            o.raw(ARRAY, b"spare", &V::array(self.spare.iter().map(|c| V::str(c))).b);
            o.str("told", told);
            put_steps(o, &self.used);
        })
    }
    /// Takes new spare codes, which are shown this once.
    fn new_spare(&mut self) -> Vec<String> {
        let all: Vec<String> = (0..SPARE).map(|_| base32(&random_bytes::<7>())[..10].to_string()).map(|c| format!("{}-{}", &c[..5], &c[5..])).collect();
        self.spare = all.iter().map(|c| kept(c)).collect();
        all
    }
}

/// How a code was.
pub(super) enum Checked {
    /// The code of this step.
    Right(u64),
    /// It was a spare one.
    Spare,
    Wrong,
    /// Too many wrong ones: wait so many seconds.
    Wait(u64),
}
#[derive(Default)]
pub(super) struct Second {
    /// Secrets that have not seen their first code, by the id of their user.
    waiting: Mutex<HashMap<[u8; 16], (Vec<u8>, Instant)>>,
    /// The steps of each user's last codes, which nobody may use again.
    used: Mutex<HashMap<[u8; 16], Vec<i64>>>,
    wrong: Mutex<HashMap<[u8; 16], (u32, Instant)>>,
}
impl Second {
    pub fn check(&self, user: [u8; 16], two: &TwoStep, typed: &str) -> Checked {
        {
            let mut all = lock(&self.wrong);
            let w = all.entry(user).or_insert((0, Instant::now()));
            if w.1.elapsed() >= PAUSE {
                w.0 = 0;
            }
            if w.0 >= TRIES {
                return Checked::Wait(PAUSE.saturating_sub(w.1.elapsed()).as_secs() + 1);
            }
            *w = (w.0 + 1, Instant::now());
        }
        let typed = plain(typed);
        let right = if let Some(step) = step_of(&two.secret, &typed, now()) {
            let mut all = lock(&self.used);
            let here = all.entry(user).or_default();
            // (whichever of them has heard of the other's)
            let fresh = [&here[..], &two.used].iter().all(|used| may_follow(step as i64, used));
            if fresh {
                note_step(here, step as i64);
            }
            fresh.then_some(Checked::Right(step))
        } else {
            two.spare.contains(&kept(&typed)).then_some(Checked::Spare)
        };
        match right {
            Some(r) => {
                lock(&self.wrong).remove(&user);
                r
            }
            None => Checked::Wrong,
        }
    }
    /// A secret for this user, and the address that an app reads it from.
    pub fn begin(&self, user: [u8; 16], name: &str) -> (String, String) {
        let secret = random_bytes::<20>().to_vec();
        let text = base32(&secret);
        let mut all = lock(&self.waiting);
        all.retain(|_, w| w.1.elapsed() < WAITS);
        all.insert(user, (secret, Instant::now()));
        let mut label = String::new();
        name.bytes().for_each(|c| if c.is_ascii_alphanumeric() || b".-_@".contains(&c) { label.push(c as char) } else { label.push_str(&format!("%{c:02X}")) });
        let uri = format!("otpauth://totp/KalkiDB:{label}?secret={text}&issuer=KalkiDB");
        (text, uri)
    }
    /// The first code of the secret that waits. What is to be kept, and the spare codes.
    pub fn confirm(&self, user: [u8; 16], typed: &str) -> Result<(Vec<u8>, Vec<String>), &'static str> {
        let secret = lock(&self.waiting).get(&user).filter(|w| w.1.elapsed() < WAITS).map(|w| w.0.clone()).ok_or("That took too long. Start again.")?;
        let step = step_of(&secret, &plain(typed), now()).ok_or("That code is wrong. Check the clock of your phone, and type the newest code.")?;
        lock(&self.used).insert(user, vec![step as i64]);
        lock(&self.waiting).remove(&user);
        let mut two = TwoStep { secret, spare: vec![], used: vec![step as i64] };
        let spare = two.new_spare();
        Ok((two.doc("turned on"), spare))
    }
    /// New spare codes in place of the old ones.
    pub fn renew(two: &TwoStep) -> (Vec<u8>, Vec<String>) {
        let mut two = two.clone();
        let spare = two.new_spare();
        (two.doc("new spare codes"), spare)
    }
}

/// Crosses out a code that `check` has found right, in what is kept now and not in what was read before: several may come with one at a
/// time, and the second step may have been changed meanwhile. False: it has been used.
pub(super) fn cross_out(srv: &Server, name: &str, peer: &Peer, user: &Known, two: &TwoStep, typed: &str, step: Option<u64>) -> crate::base::err::Res<bool> {
    let used = doc(|o| {
        o.bin("secret", 0, &two.secret);
        match step {
            Some(s) => o.i64("step", s as i64),
            None => o.str("spare", &kept(&plain(typed))),
        }
    });
    match run_it(srv, name, peer, user, |o| o.doc("used", &used)) {
        Err(e) if e.code == crate::base::err::AUTHENTICATION_FAILED => Ok(false),
        r => r.map(|()| true),
    }
}
/// Crosses out a spare code for a sign-in. None: this can't be made sure now, so nobody may come in with it, and the code counts as before.
pub(super) fn spend(srv: &Server, name: &str, peer: &Peer, user: &Known, two: &TwoStep, typed: &str) -> Option<bool> {
    let code = kept(&plain(typed));
    let tell = |o: &mut Vec<u8>| {
        o.bin("secret", 0, &two.secret);
        o.str("spare", &code);
    };
    let used = |o: &mut Vec<u8>| {
        o.doc("used", &doc(tell));
        // (not for longer than this server stays primary without the others: after that the code could not be given back)
        o.doc("writeConcern", &doc(|o| {
            o.str("w", "majority");
            o.i32("wtimeout", 4000);
        }));
    };
    let r = match said(srv, name, peer, user, used) {
        Ok(r) => r,
        Err(e) => return (e.code == crate::base::err::AUTHENTICATION_FAILED).then_some(false),
    };
    if get(&r, b"writeConcernError").is_none() {
        return Some(true);
    }
    // (what is undone with a change of the primary is undone in this order, so the code is there either way)
    let back = doc(|o| {
        tell(o);
        o.raw(ARRAY, b"left", &V::array(two.spare.iter().map(|c| V::str(c))).b);
    });
    _ = said(srv, name, peer, user, |o| {
        o.doc("back", &back);
        o.doc("writeConcern", &doc(|o| o.i32("w", 1)));
    });
    None
}
/// Keeps what belongs to this user's second step, or with nothing turns it off. The server runs the command itself, as the user.
pub(super) fn keep(srv: &Server, name: &str, peer: &Peer, user: &Known, new: Option<&[u8]>) -> crate::base::err::Res<()> {
    run_it(srv, name, peer, user, |o| match new {
        Some(d) => o.doc("set", d),
        None => o.bool("off", true),
    })
}
fn run_it(srv: &Server, name: &str, peer: &Peer, user: &Known, what: impl FnOnce(&mut Vec<u8>)) -> crate::base::err::Res<()> {
    said(srv, name, peer, user, what).and_then(run::sure).map(|_| ())
}
fn said(srv: &Server, name: &str, peer: &Peer, user: &Known, what: impl FnOnce(&mut Vec<u8>)) -> crate::base::err::Res<Vec<u8>> {
    let ((who, db), _) = user;
    let body = doc(|o| {
        o.str("twoStep", who);
        what(o);
        o.str("$db", db);
    });
    let mut sess = run::session(srv, name, peer, Some(user));
    (sess.person, sess.makes_keys) = (true, true);
    run::ask(srv, &mut sess, &body)
}
/// The second step of this user, with their id.
pub(super) fn of(srv: &Server, user: &str, db: &str) -> Option<([u8; 16], Option<TwoStep>)> {
    let cat = srv.db.catalog().ok()?;
    cat.users.iter().find(|u| u.name == user && u.db == db).map(|u| (u.id, TwoStep::of(u)))
}
/// Who has it, as `db.name`.
pub(super) fn who(srv: &Server) -> Vec<String> {
    srv.db.catalog().map_or(vec![], |c| c.users.iter().filter(|u| !u.two_step.is_empty()).map(|u| format!("{}.{}", u.db, u.name)).collect())
}
/// The user as whom a password is checked, or turned away.
pub(super) fn password_holds(srv: &Server, user: &str, db: &str, pw: &str) -> bool {
    let Ok(check) = srv.db.catalog().map(|c| crate::commands::auth::Check::of(&c, db, user)) else { return false };
    check.holds(pw)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codes_are_those_of_the_rfc() {
        // RFC 6238, appendix B, the last six of its eight digits
        let secret = b"12345678901234567890";
        for (time, want) in [(59, 287082), (1111111109, 81804), (1111111111, 50471), (1234567890, 5924), (2000000000, 279037)] {
            assert_eq!(code(secret, time / STEP), want);
        }
        assert_eq!(step_of(secret, "287082", 59 + STEP), Some(1));
        assert_eq!(step_of(secret, "287082", 59 + 2 * STEP), None);
        assert_eq!(base32(secret), "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
    }
    #[test]
    fn a_code_counts_once_and_guesses_have_an_end() {
        let s = Second::default();
        let mut two = TwoStep { secret: b"12345678901234567890".to_vec(), spare: vec![], used: vec![] };
        let spare = two.new_spare();
        let right = format!("{:06}", code(&two.secret, now() / STEP));
        assert!(matches!(s.check([1; 16], &two, &right), Checked::Right(_)));
        assert!(matches!(s.check([1; 16], &two, &right), Checked::Wrong));
        assert!(matches!(s.check([1; 16], &two, &spare[3].to_lowercase()), Checked::Spare));
        (0..TRIES).for_each(|_| assert!(matches!(s.check([2; 16], &two, "000000x"), Checked::Wrong)));
        assert!(matches!(s.check([2; 16], &two, &spare[0]), Checked::Wait(_)));
    }
}
