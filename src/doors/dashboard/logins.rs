//! Who has signed in to the dashboard. A browser keeps a random number in a cookie, and what it stands for is only here, in memory.
use crate::base::hash::hex;
use crate::base::report;
use crate::commands::auth::Mech;
use crate::commands::cmd::Server;
use crate::doors::run::Known;
use crate::doors::web_server::lock;
use crate::storage::people::User;
use crate::types::bson::random_bytes;
use crate::types::convert_bin::unhex;
use aws_lc_rs::constant_time;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long a sign-in lasts, and how many there are at a time.
const STAYS: Duration = Duration::from_secs(12 * 3600);
const MAX_LOGINS: usize = 1000;
/// So many wrong passwords, and the address has to wait this long.
const TRIES: u32 = 5;
const PAUSE: Duration = Duration::from_secs(60);

struct Login {
    token: [u8; 32],
    user: Known,
    /// What was kept of the password then: a new one ends what the old one had opened.
    password: Vec<u8>,
    since: Instant,
}
/// Wrong passwords of an address.
struct Wrong {
    tries: u32,
    last: Instant,
}
pub(super) struct Logins {
    /// Browsers send cookies to every port of a machine, so each server needs a name of its own.
    cookie: String,
    all: Mutex<Vec<Login>>,
    wrong: Mutex<HashMap<IpAddr, Wrong>>,
}
impl Logins {
    pub fn new(port: u16) -> Logins {
        Logins { cookie: format!("kalkidb_{port}"), all: Mutex::default(), wrong: Mutex::default() }
    }
    /// What this server's cookie holds, among all that a browser sends.
    fn token<'c>(&self, cookies: &'c str) -> Option<&'c str> {
        cookies.split(';').find_map(|c| c.trim().strip_prefix(&self.cookie[..])?.strip_prefix('='))
    }
    /// The user whom this cookie belongs to.
    pub fn who(&self, srv: &Server, cookies: &str) -> Option<Known> {
        let text = self.token(cookies)?;
        let mut token = [0; 32];
        unhex(text.as_bytes(), &mut token).ok().filter(|_| text.len() == 64)?;
        let mut all = lock(&self.all);
        all.retain(|l| l.since.elapsed() < STAYS);
        let i = all.iter().position(|l| constant_time::verify_slices_are_equal(&l.token, &token).is_ok())?;
        let l = &all[i];
        if !srv.db.catalog().ok()?.users.iter().any(|u| u.id == l.user.1 && kept(u) == l.password) {
            all.remove(i);
            return None;
        }
        Some(l.user.clone())
    }
    /// Lets this user in. The header that gives the browser its cookie.
    pub fn open(&self, u: &User, encrypted: bool) -> String {
        let l = Login { token: random_bytes(), user: ((u.name.clone(), u.db.clone()), u.id), password: kept(u), since: Instant::now() };
        let secure = if encrypted { "; Secure" } else { "" };
        let header = format!("Set-Cookie: {}={}; Path=/; Max-Age={}; HttpOnly; SameSite=Strict{secure}\r\n", self.cookie, hex(&l.token), STAYS.as_secs());
        let mut all = lock(&self.all);
        if all.len() >= MAX_LOGINS {
            all.remove(0);
        }
        all.push(l);
        header
    }
    /// Signs out. The header that takes the cookie away.
    pub fn close(&self, cookies: &str) -> String {
        if let Some(t) = self.token(cookies) {
            lock(&self.all).retain(|l| hex(&l.token) != t);
        }
        format!("Set-Cookie: {}=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict\r\n", self.cookie)
    }
    /// Counts one more try of this address. The seconds it has to wait instead, if it has used them up.
    pub fn may_try(&self, from: IpAddr) -> Result<(), u64> {
        let from = household(from);
        let mut all = lock(&self.wrong);
        if all.len() >= 10_000 {
            all.retain(|_, w| w.last.elapsed() < PAUSE);
        }
        let w = all.entry(from).or_insert(Wrong { tries: 0, last: Instant::now() });
        if w.last.elapsed() >= PAUSE {
            w.tries = 0;
        }
        if w.tries >= TRIES {
            return Err((PAUSE.saturating_sub(w.last.elapsed())).as_secs() + 1);
        }
        *w = Wrong { tries: w.tries + 1, last: Instant::now() };
        if w.tries == TRIES {
            report::say('W', "ACCESS", &format!("dashboard: {TRIES} tries to sign in from {from}; it has to wait for a minute if this one fails too"));
        }
        Ok(())
    }
    /// The password was right.
    pub fn forgive(&self, from: IpAddr) {
        lock(&self.wrong).remove(&household(from));
    }
}
/// Who has one address of the newer kind as a rule has 2^64 of them, which count as one.
fn household(from: IpAddr) -> IpAddr {
    match from {
        IpAddr::V6(a) => IpAddr::V6((u128::from(a) >> 64 << 64).into()),
        a => a,
    }
}
/// What tells a user's password from the next one.
fn kept(u: &User) -> Vec<u8> {
    Mech::ALL.into_iter().filter_map(|m| u.cred(m)).flat_map(|c| c.stored.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guesses_have_an_end() {
        let l = Logins::new(1);
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        (0..TRIES).for_each(|i| assert!(l.may_try(ip(&format!("2001:db8::{i}"))).is_ok()));
        assert!(l.may_try(ip("2001:db8::ffff")).is_err() && l.may_try(ip("2001:db8:1::1")).is_ok() && l.may_try(ip("10.0.0.1")).is_ok());
        l.forgive(ip("2001:db8::9"));
        assert!(l.may_try(ip("2001:db8::1")).is_ok());
    }
    #[test]
    fn cookies_of_this_server() {
        let l = Logins::new(28017);
        assert_eq!(l.token("a=b; kalkidb_28018=x; kalkidb_28017=y"), Some("y"));
        assert_eq!(l.token("kalkidb_280171=x"), None);
    }
}
