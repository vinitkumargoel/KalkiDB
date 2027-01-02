//! Who has signed in to the dashboard. A browser keeps a random number in a cookie, and what it stands for is only here, in memory.
use super::second;
use crate::base::hash::hex;
use crate::base::report;
use crate::commands::admin::guesses::household;
use crate::commands::auth::Mech;
use crate::commands::cmd::Server;
use crate::doors::run::Known;
use crate::doors::web_server::lock;
use crate::storage::people::User;
use crate::types::bson::random_bytes;
use crate::types::convert_bin::unhex;
use aws_lc_rs::constant_time;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, RandomState};
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long a sign-in lasts, and how many there are at a time.
const STAYS: Duration = Duration::from_secs(12 * 3600);
const MAX_LOGINS: usize = 1000;
/// How long a browser may take from the way back to the page itself.
const COMES: Duration = Duration::from_secs(120);
/// Those of one user.
const EACH: usize = 50;
/// Where another server on this machine may have put a cookie of our name, which would then come with ours, and before it. Only without TLS, see
/// name(). Those of a whole domain can't be taken away from here, so what comes with a request is looked through to its end.
const ELSEWHERE: [&str; 26] = [
    "/api",
    "/api/",
    "/file",
    "/sso",
    "/sso/",
    "/api/state",
    "/api/signin",
    "/api/first",
    "/api/signout",
    "/api/command",
    "/api/look",
    "/api/now",
    "/api/past",
    "/api/slow",
    "/api/limit",
    "/api/settings",
    "/api/setting",
    "/api/agents",
    "/api/keys",
    "/api/files",
    "/api/bucket",
    "/api/storage",
    "/api/logs",
    "/api/console",
    "/api/twostep",
    "/api/changes",
];
/// So many wrong passwords for one user, and the address has to wait this long before it can try that one again.
const TRIES: u32 = 5;
/// The same once it has sent so many for all users together. That alone keeps nobody out: many people can have one address.
const TRIES_THERE: u32 = 3;
const MANY: u32 = 30;
/// Addresses that are remembered, each with the users it tried.
const MOST: usize = 100_000;
const PAUSE: Duration = Duration::from_secs(60);

struct Login {
    token: [u8; 32],
    user: Known,
    /// What was kept of the password then: a new one ends what the old one had opened.
    password: Vec<u8>,
    /// The secret of the second step then. One that was set later ends what was opened without it.
    second: Vec<u8>,
    since: Instant,
    /// By this the page that the browser comes to says once that it is the one of this sign-in, when another page has sent it here.
    came: Option<String>,
}
/// Wrong passwords of an address, for one user or for all.
struct Wrong {
    tries: u32,
    last: Instant,
}
pub(super) struct Logins {
    /// Browsers send cookies to every port of a machine, so each server needs a name of its own.
    port: u16,
    all: Mutex<Vec<Login>>,
    wrong: Mutex<HashMap<(IpAddr, u64), Wrong>>,
    names: RandomState,
}
impl Logins {
    pub fn new(port: u16) -> Logins {
        Logins { port, all: Mutex::default(), wrong: Mutex::default(), names: RandomState::new() }
    }
    /// The name of the cookie. With the beginning __Host- a browser takes it from this very host only, and over TLS.
    fn name(&self, encrypted: bool) -> String {
        format!("{}kalkidb_{}", if encrypted { "__Host-" } else { "" }, self.port)
    }
    /// What the cookies of this name hold, among all that a browser sends. (Others than ours may hold anything.)
    fn tokens(&self, cookies: &str, encrypted: bool) -> Vec<[u8; 32]> {
        let (name, mut token) = (self.name(encrypted), [0; 32]);
        let all = cookies.split(';').filter_map(|c| c.trim().strip_prefix(&name[..])?.strip_prefix('='));
        all.filter_map(|t| unhex(t.as_bytes(), &mut token).ok().filter(|_| t.len() == 64).map(|_| token)).collect()
    }
    /// The user whom these cookies belong to. If they belong to several, it is the one who has just `came` in, or else the one whom the page says it
    /// shows, as `db.name`. Nobody, if it says nothing that helps: then it can't be told who asks.
    pub fn who(&self, srv: &Server, cookies: &str, encrypted: bool, shown: Option<&str>, came: Option<&str>) -> Option<Known> {
        let here = self.tokens(cookies, encrypted);
        if here.is_empty() {
            return None;
        }
        // (by what only this server can work out of them, as there can be many of both)
        let marks: HashSet<u64> = here.iter().map(|t| self.names.hash_one(t)).collect();
        let (mut all, cat) = (lock(&self.all), srv.db.catalog().ok()?);
        let ours = |l: &Login| marks.contains(&self.names.hash_one(l.token)) && here.iter().any(|t| constant_time::verify_slices_are_equal(&l.token, t).is_ok());
        let still = |l: &Login| cat.users.iter().any(|u| u.id == l.user.1 && kept(u) == l.password && holds(&l.second, &second::secret(&u.two_step)));
        let mut users: Vec<Known> = vec![];
        let mut new = None;
        all.retain_mut(|l| {
            let (stays, ours) = (l.since.elapsed() < STAYS, ours(l));
            if !stays || ours && !still(l) {
                return false;
            }
            if ours && !users.contains(&l.user) {
                users.push(l.user.clone());
            }
            if ours && came.is_some() && l.came.as_deref() == came {
                l.came = None;
                new = Some(l.user.clone()).filter(|_| l.since.elapsed() < COMES);
            }
            true
        });
        if new.is_some() {
            return new;
        }
        let meant = users.iter().position(|((name, db), _)| shown.is_some_and(|s| s.strip_prefix(&db[..]).and_then(|s| s.strip_prefix('.')) == Some(name)));
        match meant {
            Some(i) => Some(users.swap_remove(i)),
            None if users.len() == 1 => users.pop(),
            None => None,
        }
    }
    /// Lets this user in. The header that gives the browser its cookie.
    pub fn open(&self, u: &User, encrypted: bool) -> String {
        self.open_as(u, encrypted, None)
    }
    /// The same for one whom another page has sent here, and what the page that comes next has to say, see `who`.
    pub fn open_from_afar(&self, u: &User, encrypted: bool) -> (String, String) {
        let came = hex(&random_bytes::<16>());
        (self.open_as(u, encrypted, Some(came.clone())), came)
    }
    fn open_as(&self, u: &User, encrypted: bool, came: Option<String>) -> String {
        let l = Login {
            came, token: random_bytes(), user: ((u.name.clone(), u.db.clone()), u.id), password: kept(u), second: second::secret(&u.two_step), since: Instant::now() };
        let secure = if encrypted { "; Secure" } else { "" };
        let header = format!("Set-Cookie: {}={}; Path=/; Max-Age={}; HttpOnly; SameSite=Strict{secure}\r\n", self.name(encrypted), hex(&l.token), STAYS.as_secs()) + &self.only(encrypted);
        let mut all = lock(&self.all);
        let mut of: HashMap<[u8; 16], usize> = HashMap::new();
        all.iter().for_each(|l| *of.entry(l.user.1).or_default() += 1);
        // (the one with the most loses one, so that nobody can sign out others by signing in often)
        let most = if of.get(&u.id).is_some_and(|n| *n >= EACH) { Some(u.id) } else { of.iter().filter(|_| all.len() >= MAX_LOGINS).max_by_key(|o| o.1).map(|o| *o.0) };
        if let Some(i) = most.and_then(|id| all.iter().position(|l| l.user.1 == id)) {
            all.remove(i);
        }
        all.push(l);
        header
    }
    /// Whoever has these cookies has just shown a code of this secret.
    pub fn proven(&self, cookies: &str, encrypted: bool, secret: &[u8]) {
        let here = self.tokens(cookies, encrypted);
        lock(&self.all).iter_mut().filter(|l| here.contains(&l.token)).for_each(|l| l.second = secret.to_vec());
    }
    /// Whoever has these cookies has just changed the password of this user, their own: that ends all sign-ins but this one.
    pub fn renewed(&self, cookies: &str, encrypted: bool, u: &User) {
        let here = self.tokens(cookies, encrypted);
        lock(&self.all).iter_mut().filter(|l| l.user.1 == u.id && here.contains(&l.token)).for_each(|l| l.password = kept(u));
    }
    /// Signs out. The header that takes the cookie away.
    pub fn close(&self, cookies: &str, encrypted: bool) -> String {
        let gone = self.tokens(cookies, encrypted);
        lock(&self.all).retain(|l| !gone.contains(&l.token));
        // (a browser takes no word about a cookie with __Host- that isn't Secure)
        let secure = if encrypted { "; Secure" } else { "" };
        format!("Set-Cookie: {}=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict{secure}\r\n", self.name(encrypted)) + &self.only(encrypted)
    }
    /// The headers that take away cookies of this name that we have not set.
    fn only(&self, encrypted: bool) -> String {
        if encrypted {
            return String::new();
        }
        ELSEWHERE.iter().map(|at| format!("Set-Cookie: {}=; Path={at}; Max-Age=0; HttpOnly; SameSite=Strict\r\n", self.name(false))).collect()
    }
    /// Where the tries of an address are counted: those for one user, and those for all. Many people can have one address, and the mistakes
    /// of one of them don't keep the others out.
    fn counts(&self, from: IpAddr, user: &str, db: &str) -> [(IpAddr, u64); 2] {
        let from = household(from);
        [(from, self.names.hash_one((user, db)) | 1), (from, 0)]
    }
    /// Counts one more try of this address. The seconds it has to wait instead, if it has used them up.
    pub fn may_try(&self, from: IpAddr, user: &str, db: &str) -> Result<(), u64> {
        let mut all = lock(&self.wrong);
        if all.len() >= MOST {
            all.retain(|_, w| w.last.elapsed() < PAUSE);
            if all.len() >= MOST {
                all.clear();
            }
        }
        let keys = self.counts(from, user, db);
        let of_late = |k| all.get(k).filter(|w: &&Wrong| w.last.elapsed() < PAUSE);
        let was = [&keys[0], &keys[1]].map(|k| of_late(k).map_or(0, |w| w.tries));
        let most = if was[1] >= MANY { TRIES_THERE } else { TRIES };
        if let Some(w) = of_late(&keys[0]).filter(|w| w.tries >= most) {
            return Err(PAUSE.saturating_sub(w.last.elapsed()).as_secs() + 1);
        }
        for (key, was) in keys.into_iter().zip(was) {
            all.insert(key, Wrong { tries: was + 1, last: Instant::now() });
        }
        if was[0] + 1 == TRIES {
            report::say('W', "ACCESS", &format!("dashboard: {TRIES} tries to sign in as one user from {}; it has to wait for a minute if this one fails too", keys[0].0));
        }
        if was[1] + 1 == MANY {
            report::say('W', "ACCESS", &format!("dashboard: {MANY} tries to sign in from {} within a short time", keys[0].0));
        }
        Ok(())
    }
    /// The password was right. The tries for other users still count: who has a user of their own could go on guessing otherwise.
    pub fn forgive(&self, from: IpAddr, user: &str, db: &str) {
        let mut all = lock(&self.wrong);
        let [own, every] = self.counts(from, user, db);
        let n = all.remove(&own).map_or(0, |w| w.tries);
        if let Some(w) = all.get_mut(&every) {
            w.tries = w.tries.saturating_sub(n);
        }
    }
}
/// Does a sign-in with this secret of the second step hold, now that the user has that one?
fn holds(then: &[u8], now: &[u8]) -> bool {
    now.is_empty() || then == now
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
        let may = |at: &str, who: &str| l.may_try(ip(at), who, "admin").is_ok();
        (0..TRIES).for_each(|i| assert!(may(&format!("2001:db8::{i}"), "ann")));
        assert!(!may("2001:db8::ffff", "ann") && may("2001:db8:1::1", "ann") && may("10.0.0.1", "ann"));
        // another user is not kept out, and one who signs in doesn't make room for more tries of the first
        assert!(may("2001:db8::1", "bob"));
        l.forgive(ip("2001:db8::9"), "bob", "admin");
        assert!(!may("2001:db8::1", "ann"));
        l.forgive(ip("2001:db8::9"), "ann", "admin");
        assert!(may("2001:db8::1", "ann"));
        // tries for many keep nobody out, but each of them has fewer then
        assert!((0..200).all(|i| may("10.0.0.2", &format!("user{i}"))));
        assert_eq!((0..9).filter(|_| may("10.0.0.2", "eve")).count() as u32, TRIES_THERE);
    }
    #[test]
    fn cookies_of_this_server() {
        let l = Logins::new(28017);
        let [x, y, z] = [1u8, 2, 3].map(|n| hex(&[n; 32]));
        let found = |cookies: String, encrypted| l.tokens(&cookies, encrypted).iter().map(|t| t[0]).collect::<Vec<_>>();
        assert_eq!(found(format!("a=b; kalkidb_28018={x}; kalkidb_28017={y}; kalkidb_28017=zz; kalkidb_28017={z}"), false), [2, 3]);
        assert!(found(format!("kalkidb_280171={x}; kalkidb_28017={y}"), true).is_empty());
        assert_eq!(found(format!("kalkidb_28017={x}; __Host-kalkidb_28017={y}"), true), [2]);
        // however many others have put before it
        assert_eq!(found(format!("{}kalkidb_28017={y}", format!("kalkidb_28017={x}; ").repeat(150)), false).last(), Some(&2));
    }
}
