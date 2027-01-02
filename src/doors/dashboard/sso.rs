//! Single sign-on with OpenID Connect, as Google, Microsoft, Okta, Auth0 and Keycloak speak it. docs/dashboard.md.
//!
//! It is off until the environment names a provider. Who signs in there is the user of the database whose name is the person's email
//! address, and may do what that user may do. Nobody is made by signing in.
//!
//! The answer is asked for by the server itself, straight from the provider and over TLS, after a code that only this browser got.
//! So the certificate of the provider says who answers, which OpenID Connect (Core 3.1.3.7) takes in place of a signature on the token.
mod token;

use crate::backups::vault::s3::{Host, ask};
use crate::base::base64::{base64, put_base64, read_base64};
use crate::base::clock::now_ms;
use crate::base::hash::{hex, sha256};
use crate::commands::admin::guesses::household;
use crate::doors::web_server::{Answer, Request, lock, refuse};
use crate::storage::people::User;
use crate::storage::store::Catalog;
use crate::types::bson::*;
use crate::types::json_text;
use aws_lc_rs::{constant_time, hmac};
use std::collections::VecDeque;
use std::io::Read;
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
pub use token::Refused;

/// How long one has to sign in at the provider.
const WAITS: Duration = Duration::from_secs(600);
/// So many sign-ins that have ended are remembered, so that none counts twice.
const MOST_ENDED: usize = 10_000;
/// How long the provider's list of its addresses is taken as it was.
const FRESH: Duration = Duration::from_secs(3600);
const TIME: Duration = Duration::from_secs(10);
/// A provider may take so long for an answer in all. After a failure it is left alone for a while.
const WHOLE: Duration = Duration::from_secs(20);
const PAUSE: Duration = Duration::from_secs(10);
/// So many threads of the door may wait for the provider, and so many of them for one address. The others are for whoever has a password.
/// As many again can wait for such a place, and so long.
const MOST_ASK: usize = 8;
const MOST_ASK_EACH: usize = 3;
const FOR_A_PLACE: Duration = Duration::from_secs(5);
/// So many wait for what another one asks the provider, and so long.
const MOST_BESIDE: usize = 4;
const BESIDE: Duration = Duration::from_secs(2);
/// The longest answer of a provider.
const LONGEST: u64 = 1 << 20;

/// A sign-in that is under way. Nothing is kept of it here, as anyone can begin any number of them: its name holds when it began and a proof
/// that it is from here, and the secrets follow from the name.
struct Waiting {
    state: String,
    verifier: String,
    nonce: String,
}
/// Lets one at a time ask the provider for something.
#[derive(Default)]
struct Asks {
    busy: AtomicBool,
    beside: AtomicUsize,
}
struct Turn<'a>(&'a Asks);
impl Turn<'_> {
    fn take(a: &Asks) -> Option<Turn<'_>> {
        (!a.busy.swap(true, AcqRel)).then(|| Turn(a))
    }
}
impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.busy.store(false, Release);
    }
}
impl Asks {
    /// Waits a little until the one whose turn it is has done. False: that took too long, or too many wait.
    fn wait(&self) -> bool {
        let until = Instant::now() + BESIDE;
        let few = self.beside.fetch_add(1, AcqRel) < MOST_BESIDE;
        while few && self.busy.load(Acquire) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        self.beside.fetch_sub(1, AcqRel);
        few && !self.busy.load(Acquire)
    }
}
/// Who asks the provider for the name of somebody, and who waits to do that.
#[derive(Default)]
struct Asking {
    now: Vec<IpAddr>,
    wait: Vec<IpAddr>,
}
struct Seat<'a>(&'a Mutex<Asking>, IpAddr);
impl Seat<'_> {
    /// None: others have all places, and keep them.
    fn take(all: &Mutex<Asking>, from: IpAddr) -> Option<Seat<'_>> {
        let (from, until) = (household(from), Instant::now() + FOR_A_PLACE);
        let of = |l: &[IpAddr]| l.iter().filter(|a| **a == from).count();
        let fits = |l: &[IpAddr]| l.len() < MOST_ASK && of(l) < MOST_ASK_EACH;
        let mut a = lock(all);
        if !fits(&a.wait) {
            return None;
        }
        a.wait.push(from);
        while !fits(&a.now) && Instant::now() < until {
            drop(a);
            std::thread::sleep(Duration::from_millis(20));
            a = lock(all);
        }
        drop_one(&mut a.wait, from);
        fits(&a.now).then(|| {
            a.now.push(from);
            Seat(all, from)
        })
    }
}
impl Drop for Seat<'_> {
    fn drop(&mut self) {
        drop_one(&mut lock(self.0).now, self.1);
    }
}
fn drop_one(l: &mut Vec<IpAddr>, a: IpAddr) {
    if let Some(i) = l.iter().position(|x| *x == a) {
        l.swap_remove(i);
    }
}
/// What is known of the provider's addresses, and when they were asked for in vain.
#[derive(Default)]
struct Found {
    places: Option<(Places, Instant)>,
    failed: Option<Instant>,
}
#[derive(Clone)]
struct Places {
    sign_in: String,
    token: String,
    /// Where the keys are with which it signs. Empty: it doesn't say.
    keys: String,
    /// The secret goes in the form, not in a header.
    posts: bool,
}
pub struct Sso {
    issuer: String,
    client: String,
    secret: String,
    claim: String,
    pub name: String,
    /// Where the provider sends the browser back to, if it is not the address that the browser asked for.
    redirect: Option<String>,
    port: u16,
    places: Mutex<Found>,
    asks_places: Asks,
    asks_keys: Asks,
    asking: Mutex<Asking>,
    /// From this follow the secrets of each sign-in. None outlives the server.
    secret_here: [u8; 32],
    ended: Mutex<VecDeque<String>>,
    /// Other applications of the provider whose tokens give a temporary key for files.
    audience: Vec<String>,
    keys: Mutex<token::Keys>,
}

/// Text as it stands in an address or a form.
fn coded(s: &str) -> String {
    s.bytes().map(|c| if c.is_ascii_alphanumeric() || b"-._~".contains(&c) { (c as char).to_string() } else { format!("%{c:02X}") }).collect()
}
/// The value of this name in what follows a question mark.
pub(super) fn part(query: &str, name: &str) -> Option<String> {
    let v = query.split('&').find_map(|p| p.split_once('=').filter(|p| p.0 == name))?.1;
    let (mut o, mut b) = (vec![], v.bytes());
    while let Some(c) = b.next() {
        o.push(match c {
            b'+' => b' ',
            b'%' => u8::from_str_radix(std::str::from_utf8(&[b.next()?, b.next()?]).ok()?, 16).ok()?,
            c => c,
        });
    }
    String::from_utf8(o).ok()
}
fn url_base64(b: &[u8]) -> String {
    let mut o = vec![];
    put_base64(b, true, &mut o);
    String::from_utf8(o).unwrap_or_default()
}
/// May the secret and the codes go here? Only encrypted, but for a provider on this machine.
fn safe(url: &str) -> bool {
    let near = |h: &str| h.eq_ignore_ascii_case("localhost") || h.trim_matches(['[', ']']).parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    Host::read(url).is_ok_and(|(h, _)| url.starts_with("https://") || near(&h.name)) && url.bytes().all(|c| c > b' ' && c < 127)
}
/// Sends a request and takes the JSON that comes back.
fn fetch(url: &str, method: &str, headers: &[(String, String)], body: &[u8]) -> Result<Vec<u8>, String> {
    if !safe(url) {
        return Err(format!("{url} is no https address"));
    }
    let (host, path) = Host::read(url)?;
    let at = (host.name.trim_matches(['[', ']']), host.port).to_socket_addrs().map_err(|e| format!("{}: {e}", host.name))?;
    let mut sock = Err(format!("{} has no address", host.name));
    for a in at {
        sock = TcpStream::connect_timeout(&a, TIME).map_err(|e| format!("{}: {e}", host.name));
        if sock.is_ok() {
            break;
        }
    }
    let sock = sock?;
    sock.set_read_timeout(Some(TIME)).and_then(|_| sock.set_write_timeout(Some(TIME))).map_err(|e| e.to_string())?;
    // (the times above are for each read, and there can be many)
    let (_over, ends) = mpsc::channel::<()>();
    let whole = sock.try_clone().map_err(|e| e.to_string())?;
    _ = std::thread::Builder::new().name("sso".into()).stack_size(64 << 10).spawn(move || {
        if ends.recv_timeout(WHOLE) == Err(mpsc::RecvTimeoutError::Timeout) {
            _ = whole.shutdown(std::net::Shutdown::Both);
        }
    });
    let conn = host.over(sock).map_err(|e| e.to_string())?;
    let mut all = vec![("host".to_string(), host.header()), ("accept".to_string(), "application/json".to_string()), ("connection".to_string(), "close".to_string())];
    all.extend_from_slice(headers);
    let target = if path.is_empty() { "/" } else { path };
    let a = ask(conn, method, target, &all, body).map_err(|e| format!("{}: {e}", host.name))?;
    let code = a.code;
    let mut got = vec![];
    a.take(LONGEST).read_to_end(&mut got).map_err(|e| format!("{}: {e}", host.name))?;
    if code != 200 {
        return Err(format!("{} answered {code}: {}", host.name, String::from_utf8_lossy(&got[..got.len().min(300)])));
    }
    json_text::read(&got, DOC).map(|v| v.el().v.to_vec()).map_err(|_| format!("{} answered with something that is no JSON", host.name))
}

/// What a token says, if it was made for us, for this sign-in, and holds now. The name of the person.
fn person(claims: &[u8], issuer: &str, client: &str, nonce: &str, claim: &str, now: i64) -> Result<String, &'static str> {
    let text = |k| opt_str(claims, k).unwrap_or("");
    let ours = |e: El| if e.t == ARRAY { e.items().any(|a| a.as_str() == Some(client)) && text("azp") == client } else { e.as_str() == Some(client) };
    if text("iss") != issuer {
        return Err("The answer comes from another provider than the one that is set.");
    }
    if !get(claims, b"aud").is_some_and(ours) {
        return Err("The answer was made for another application.");
    }
    if !get(claims, b"exp").is_some_and(|e| e.is_num() && e.as_f64() as i64 > now) {
        return Err("The answer is no longer valid. Check the clock of the server.");
    }
    if text("nonce") != nonce {
        return Err("The answer belongs to another sign-in.");
    }
    person_of(claims, claim)
}
/// The name that a token gives a person.
fn person_of(claims: &[u8], claim: &str) -> Result<String, &'static str> {
    // anyone can type an address at some providers, so only one that the provider has checked counts
    if claim == "email" && !get(claims, b"email_verified").is_some_and(|e| e.t == BOOL && e.truthy() || e.as_str() == Some("true")) {
        return Err("The provider doesn't say that this email address has been checked.");
    }
    opt_str(claims, claim).filter(|n| !n.is_empty()).map(String::from).ok_or("The provider's answer has no name for this person.")
}

/// The user that is a person of this name. One that is made for single sign-on is of $external, which has no passwords; one that is there
/// already may sign in too, if nobody can choose what the `claim` says: an address that the provider has checked, or its own number for the
/// person. What people can change themselves at many providers must not open the account of somebody else. (Those of keys are nobody's.)
pub(super) fn user<'c>(cat: &'c Catalog, name: &str, claim: &str) -> Option<&'c User> {
    let all = if matches!(claim, "email" | "sub") { &["$external", "admin"][..] } else { &["$external"] };
    all.iter().find_map(|db| cat.users.iter().find(|u| u.db == *db && u.name == name && u.settings_field().is_none())).map(|u| &**u)
}

impl Sso {
    pub fn issuer(&self) -> &str {
        &self.issuer
    }
    /// What the environment says. None: there is no single sign-on.
    pub fn from_environment(port: u16) -> Option<Sso> {
        let var = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let issuer = var("KALKIDB_SSO_ISSUER")?;
        let secret = match (var("KALKIDB_SSO_CLIENT_SECRET"), var("KALKIDB_SSO_CLIENT_SECRET_FILE")) {
            (None, Some(f)) => match std::fs::read_to_string(&f).map(|s| s.trim().to_string()) {
                Ok(s) if !s.is_empty() => s,
                r => {
                    let why = r.map_or_else(|e| e.to_string(), |_| "there is nothing in it".into());
                    crate::base::report::say('W', "ACCESS", &format!("there is no single sign-on: KALKIDB_SSO_CLIENT_SECRET_FILE {f}: {why}"));
                    return None;
                }
            },
            (s, _) => s.unwrap_or_default(),
        };
        let Some(client) = var("KALKIDB_SSO_CLIENT_ID").filter(|_| safe(&issuer)) else {
            crate::base::report::say('W', "ACCESS", "there is no single sign-on: KALKIDB_SSO_ISSUER has to be an https address, and KALKIDB_SSO_CLIENT_ID be set");
            return None;
        };
        Some(Sso {
            issuer,
            client,
            secret,
            claim: var("KALKIDB_SSO_CLAIM").unwrap_or_else(|| "email".into()),
            name: var("KALKIDB_SSO_NAME").unwrap_or_else(|| "single sign-on".into()),
            redirect: var("KALKIDB_SSO_REDIRECT"),
            port,
            places: Mutex::default(),
            asks_places: Asks::default(),
            asks_keys: Asks::default(),
            asking: Mutex::default(),
            secret_here: random_bytes(),
            ended: Mutex::default(),
            audience: var("KALKIDB_SSO_AUDIENCE").iter().flat_map(|l| l.split(',')).map(|c| c.trim().to_string()).filter(|c| !c.is_empty()).collect(),
            keys: Mutex::default(),
        })
    }
    fn places(&self) -> Result<Places, String> {
        let known = || {
            let f = lock(&self.places);
            let (p, since) = f.places.clone().map_or((None, Duration::MAX), |(p, t)| (Some(p), t.elapsed()));
            (p, since < FRESH, f.failed.is_some_and(|t| t.elapsed() < PAUSE))
        };
        let away = || "the provider can't be asked now for its addresses".to_string();
        let (p, fresh, failed) = known();
        // (they hardly ever change, so the old ones do until there are new ones)
        match (p, Turn::take(&self.asks_places)) {
            (Some(p), _) if fresh || failed => Ok(p),
            (Some(p), None) => Ok(p),
            (None, _) if failed => Err(away()),
            (None, None) => if self.asks_places.wait() { known().0.ok_or_else(away) } else { Err(away()) },
            (old, Some(_turn)) => self.find_places().or_else(|e| {
                lock(&self.places).failed = Some(Instant::now());
                old.ok_or(e)
            }),
        }
    }
    fn find_places(&self) -> Result<Places, String> {
        let d = fetch(&format!("{}/.well-known/openid-configuration", self.issuer.trim_end_matches('/')), "GET", &[], b"")?;
        let at = |k: &str| opt_str(&d, k).filter(|u| safe(u)).map(String::from).ok_or(format!("the provider names no {k}"));
        let ways: Vec<&str> = get(&d, b"token_endpoint_auth_methods_supported").iter().flat_map(|l| l.items()).filter_map(|w| w.as_str()).collect();
        let p = Places { sign_in: at("authorization_endpoint")?, token: at("token_endpoint")?, keys: at("jwks_uri").unwrap_or_default(), posts: !ways.is_empty() && !ways.contains(&"client_secret_basic") && ways.contains(&"client_secret_post") };
        *lock(&self.places) = Found { places: Some((p.clone(), Instant::now())), failed: None };
        Ok(p)
    }
    /// The cookie that ties the way to the provider to this browser. Lax: the provider sends the browser back from its own site.
    fn cookie(&self, encrypted: bool, value: &str, age: u64) -> String {
        let (begin, secure) = if encrypted { ("__Host-", "; Secure") } else { ("", "") };
        format!("Set-Cookie: {begin}kalkidb_sso_{}={value}; Path=/; Max-Age={age}; HttpOnly; SameSite=Lax{secure}\r\n", self.port)
    }
    fn has_cookie(&self, cookies: &str, encrypted: bool, value: &str) -> bool {
        let name = format!("{}kalkidb_sso_{}", if encrypted { "__Host-" } else { "" }, self.port);
        cookies.split(';').any(|c| c.trim().strip_prefix(&name[..]).and_then(|c| c.strip_prefix('=')) == Some(value))
    }
    /// Where the provider sends the browser back to.
    fn back(&self, r: &Request, encrypted: bool) -> String {
        self.redirect.clone().unwrap_or_else(|| format!("http{}://{}/sso/callback", if encrypted { "s" } else { "" }, r.host()))
    }
    /// What belongs to the sign-in of this name.
    fn begun(&self, name: &str) -> Waiting {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.secret_here);
        let of = |what: &str| hex(hmac::sign(&key, format!("{what} {name}").as_bytes()).as_ref());
        Waiting { state: format!("{name}-{}", of("name")), verifier: of("verifier"), nonce: of("nonce") }
    }
    /// The same for what a browser brings back, if it was begun here not too long ago, and has not ended yet.
    fn under_way(&self, state: &str) -> Option<Waiting> {
        let (name, _) = state.rsplit_once('-')?;
        let w = self.begun(name);
        let began = i64::from_str_radix(name.split_once('-')?.0, 16).ok()?;
        constant_time::verify_slices_are_equal(w.state.as_bytes(), state.as_bytes()).ok()?;
        if !(0..WAITS.as_millis() as i64).contains(&(now_ms() - began)) {
            return None;
        }
        let mut ended = lock(&self.ended);
        if ended.iter().any(|s| s == state) {
            return None;
        }
        if ended.len() >= MOST_ENDED {
            ended.pop_front();
        }
        ended.push_back(state.into());
        Some(w)
    }
    /// Sends the browser to the provider.
    pub fn start(&self, r: &Request, encrypted: bool) -> Answer {
        let places = match self.places() {
            Ok(p) => p,
            Err(e) => return failed(&e),
        };
        let Waiting { state, verifier, nonce } = self.begun(&format!("{:x}-{}", now_ms(), hex(&random_bytes::<16>())));
        let back = self.back(r, encrypted);
        let challenge = url_base64(&sha256(verifier.as_bytes()));
        let to = format!(
            "{}{}response_type=code&client_id={}&redirect_uri={}&scope={}&state={state}&nonce={nonce}&code_challenge={challenge}&code_challenge_method=S256",
            places.sign_in,
            if places.sign_in.contains('?') { '&' } else { '?' },
            coded(&self.client),
            coded(&back),
            coded("openid email profile"),
        );
        go(&to, self.cookie(encrypted, &state, WAITS.as_secs()))
    }
    /// The browser is back. The name of the person who signed in, or why they can't come in.
    pub fn finish(&self, r: &Request, from: IpAddr, encrypted: bool) -> Result<String, Answer> {
        let state = part(&r.query, "state").unwrap_or_default();
        let w = Some(&state).filter(|s| self.has_cookie(&r.cookie, encrypted, s)).and_then(|s| self.under_way(s));
        let Some(w) = w else { return Err(no("This sign-in has ended, or was begun in another browser. Start again.")) };
        let Some(code) = part(&r.query, "code") else { return Err(no("The provider didn't let you in.")) };
        let Some(_seat) = Seat::take(&self.asking, from) else { return Err(failed("too many sign-ins wait for the provider")) };
        self.name_of(&code, &w, &self.back(r, encrypted)).map_err(|e| failed(&e))
    }
    fn name_of(&self, code: &str, w: &Waiting, back: &str) -> Result<String, String> {
        let places = self.places()?;
        let mut form = format!("grant_type=authorization_code&code={}&redirect_uri={}&code_verifier={}&client_id={}", coded(code), coded(back), w.verifier, coded(&self.client));
        let mut headers = vec![("content-type".to_string(), "application/x-www-form-urlencoded".to_string())];
        if places.posts {
            form.push_str(&format!("&client_secret={}", coded(&self.secret)));
        } else if !self.secret.is_empty() {
            headers.push(("authorization".to_string(), format!("Basic {}", base64(format!("{}:{}", coded(&self.client), coded(&self.secret)).as_bytes()))));
        }
        let d = fetch(&places.token, "POST", &headers, form.as_bytes())?;
        let token = opt_str(&d, "id_token").ok_or("the provider sent no id_token")?;
        let middle = token.split('.').nth(1).ok_or("the id_token can't be read")?;
        let mut claims = vec![];
        read_base64(middle.trim_end_matches('=').as_bytes(), true, &mut claims).map_err(|_| "the id_token can't be read")?;
        let claims = json_text::read(&claims, DOC).map_err(|_| "the id_token can't be read")?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        Ok(person(claims.el().v, &self.issuer, &self.client, &w.nonce, &self.claim, now)?)
    }
    /// The user that a person of this name is here.
    pub(super) fn user_named<'c>(&self, cat: &'c Catalog, name: &str) -> Option<&'c User> {
        user(cat, name, &self.claim)
    }
    /// The header that takes the cookie of the way away.
    pub fn done(&self, encrypted: bool) -> String {
        self.cookie(encrypted, "", 0)
    }
}

/// An answer that sends the browser elsewhere.
pub(super) fn go(to: &str, cookies: String) -> Answer {
    Answer { code: "302 Found", kind: "text/plain; charset=utf-8", more: format!("Location: {to}\r\nCache-Control: no-store\r\n{cookies}"), body: vec![] }
}
/// A page that says why somebody can't come in, with the way back.
pub(super) fn no(why: &str) -> Answer {
    let why = why.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let mut a = refuse("403 Forbidden", "");
    a.kind = "text/html; charset=utf-8";
    a.body = format!("<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content=\"width=device-width,initial-scale=1\"><title>Sign in · KalkiDB</title><link rel=icon href=\"/icon.svg\"><link rel=stylesheet href=\"/app.css\"><link rel=stylesheet href=\"/access.css\"><main class=a-refused><img src=\"/icon.svg\" alt=\"\"><h1>You are not signed in</h1><p>{why}</p><a class=\"btn main\" href=\"/\">Back to the sign-in</a></main>").into_bytes();
    a
}
/// What went wrong with the provider is for whoever runs the server, not for whoever came by.
fn failed(e: &str) -> Answer {
    crate::base::report::say('W', "ACCESS", &format!("single sign-on: {e}"));
    no("Single sign-on failed. The server's log says why.")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_token_that_was_made_for_this_sign_in_counts() {
        let token = |iss: &str, aud: &str, exp: i64, nonce: &str, verified: bool| {
            doc(|o| {
                o.str("iss", iss);
                o.str("aud", aud);
                o.i64("exp", exp);
                o.str("nonce", nonce);
                o.str("email", "a@b.c");
                o.bool("email_verified", verified);
            })
        };
        let of = |t: Vec<u8>| person(&t, "https://p", "me", "n", "email", 100);
        assert_eq!(of(token("https://p", "me", 101, "n", true)).as_deref(), Ok("a@b.c"));
        for wrong in [token("https://q", "me", 101, "n", true), token("https://p", "you", 101, "n", true), token("https://p", "me", 100, "n", true), token("https://p", "me", 101, "m", true), token("https://p", "me", 101, "n", false)] {
            assert!(of(wrong).is_err());
        }
    }
    #[test]
    fn addresses() {
        assert_eq!(part("a=1&code=x%2Fy+z&b=", "code").as_deref(), Some("x/y z"));
        assert!(safe("https://p.example/x") && safe("http://127.0.0.1:5556") && safe("http://localhost/a") && !safe("http://p.example") && !safe("https://p/ x"));
        assert_eq!(coded("a b@c/"), "a%20b%40c%2F");
    }
}
