//! The cheaper storage that files can be moved to, each a "tier" with a name that rules use as the class of storage, and the command
//! manageFileTiers. The settings hold the secrets of other services, so they are kept as those of alerts are: with a user of their own, whom
//! nobody can sign in as, and nobody is shown them (storage/people.rs).
use super::cloud::{Cloud, Reader};
use super::{google, left, mover};
use crate::backups::vault::s3::Host;
use crate::base::base64::unbase64;
use crate::base::cluster_part::{Part, part};
use crate::base::err::*;
use crate::base::hash::hex;
use crate::base::report;
use crate::commands::cmd::{Cx, Server};
use crate::commands::rights::On;
use crate::doors::files::Files;
use crate::doors::files::events::{SERVER, allowed, check_address};
use crate::doors::keys::{Changing, ask_for_key};
use crate::doors::run;
use crate::doors::web_server::lock;
use crate::storage::people::KEEPS;
use crate::types::bson::*;
use crate::types::convert_bin::unhex;
use std::collections::HashMap;
use std::io;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Duration;

/// The user that keeps the settings. S3 keys have names with this beginning too.
pub const KEEPER: &str = "s3.tiers";
/// The class of files that are here.
pub const STANDARD: &str = "STANDARD";
/// Classes of Amazon's that a tier can't have as its name: that of files that are here, and those from which nobody can read at once, as
/// programs wouldn't even try.
const NOT: [&str; 4] = [STANDARD, "REDUCED_REDUNDANCY", "GLACIER", "DEEP_ARCHIVE"];
const MOST: usize = 50;
/// The files of a tier stay there for so many days at the most after nobody needs them any more.
const MOST_DAYS: i64 = 3650;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Kind {
    #[default]
    S3,
    Google,
    Azure,
}
/// The words for them, and the classes that can be read from at once.
const KINDS: [(&str, Kind, &[&str]); 3] = [
    ("s3", Kind::S3, &["STANDARD", "STANDARD_IA", "ONEZONE_IA", "INTELLIGENT_TIERING", "GLACIER_IR", "REDUCED_REDUNDANCY", "EXPRESS_ONEZONE"]),
    ("google", Kind::Google, &["STANDARD", "NEARLINE", "COLDLINE", "ARCHIVE"]),
    ("azure", Kind::Azure, &["Hot", "Cool", "Cold"]),
];
impl Kind {
    fn row(self) -> &'static (&'static str, Kind, &'static [&'static str]) {
        KINDS.iter().find(|k| k.1 == self).unwrap_or(&KINDS[0])
    }
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tier {
    pub name: String,
    pub kind: Kind,
    /// Empty: the usual one of its kind.
    pub url: String,
    /// At Azure the container.
    pub bucket: String,
    /// What the names of all objects begin with.
    pub prefix: String,
    pub region: String,
    /// The id of the access key, or the name of the storage account. Google has it in the key file.
    pub id: String,
    pub secret: String,
    /// The class that new objects get there. Empty: that of the bucket.
    pub class: String,
    /// What no file needs any more stays there for so many days.
    pub keep_days: i64,
}
impl Tier {
    pub(super) fn endpoint(&self) -> String {
        match self.kind {
            _ if !self.url.is_empty() => self.url.clone(),
            Kind::S3 => format!("https://s3.{}.amazonaws.com{}", self.region, if self.region.starts_with("cn-") { ".cn" } else { "" }),
            Kind::Google => "https://storage.googleapis.com".into(),
            Kind::Azure => format!("https://{}.blob.core.windows.net", self.id),
        }
    }
    fn write(&self, o: &mut Vec<u8>, all: bool) {
        o.str("name", &self.name);
        o.str("kind", self.kind.row().0);
        for (k, v) in [("endpoint", &self.url), ("bucket", &self.bucket), ("prefix", &self.prefix), ("region", &self.region), ("id", &self.id), ("class", &self.class)] {
            if !v.is_empty() {
                o.str(k, v);
            }
        }
        o.i64("keepDays", self.keep_days);
        if all {
            o.str("secret", &self.secret);
        }
    }
    fn read(d: &[u8]) -> Option<Tier> {
        let text = |k| opt_str(d, k).unwrap_or("").to_string();
        let kind = KINDS.iter().find(|k| Some(k.0) == opt_str(d, "kind"))?.1;
        Some(Tier {
            name: opt_str(d, "name")?.into(),
            kind,
            url: text("endpoint"),
            bucket: text("bucket"),
            prefix: text("prefix"),
            region: text("region"),
            id: text("id"),
            secret: text("secret"),
            class: text("class"),
            keep_days: opt_int(d, "keepDays", 0),
        })
    }
    /// Takes what a command says, and leaves the rest as it is.
    fn set(&mut self, body: &[u8]) -> Res<()> {
        for (k, to) in
            [("endpoint", &mut self.url), ("bucket", &mut self.bucket), ("prefix", &mut self.prefix), ("region", &mut self.region), ("id", &mut self.id), ("secret", &mut self.secret), ("class", &mut self.class)]
        {
            if let Some(v) = opt_str(body, k) {
                *to = v.trim().into();
            }
        }
        self.keep_days = opt_int(body, "keepDays", self.keep_days);
        self.url = self.url.trim_end_matches('/').into();
        // (a prefix is a folder there)
        self.prefix = self.prefix.trim_matches('/').into();
        if !self.prefix.is_empty() {
            self.prefix.push('/');
        }
        if self.kind == Kind::S3 && self.region.is_empty() {
            self.region = "us-east-1".into();
        }
        self.check().map_err(|why| fault(BAD_VALUE, why))
    }
    fn check(&self) -> Result<(), String> {
        let plain = |s: &str, more: &[u8]| s.bytes().all(|c| c.is_ascii_alphanumeric() || more.contains(&c));
        if self.bucket.len() < 3 || self.bucket.len() > 222 || !plain(&self.bucket, b"-._") {
            return Err("\"bucket\" has to name the bucket there, or the container at Azure.".into());
        }
        if self.prefix.len() > 500 || self.prefix.contains(char::is_control) || self.prefix.contains("//") {
            return Err("A prefix can have 500 bytes, and is a folder in the bucket there.".into());
        }
        if !plain(&self.region, b"-") || self.region.len() > 50 {
            return Err("A region is something like eu-central-1.".into());
        }
        if !(0..=MOST_DAYS).contains(&self.keep_days) {
            return Err(format!("\"keepDays\" is a number of days from 0 to {MOST_DAYS}."));
        }
        if self.secret.is_empty() {
            return Err("\"secret\" has to be the secret of the access key, the key of the storage account at Azure, or the JSON key file of a service account at Google.".into());
        }
        match self.kind {
            Kind::S3 if self.id.is_empty() || self.id.len() > 200 || !self.id.bytes().all(|c| c.is_ascii_graphic()) => return Err("\"id\" has to be the id of the access key.".into()),
            Kind::S3 if !self.secret.bytes().all(|c| c.is_ascii_graphic()) => return Err("The secret of the access key can't be read.".into()),
            Kind::Azure if self.id.len() < 3 || self.id.len() > 24 || !self.id.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) => return Err("\"id\" has to be the name of the storage account.".into()),
            Kind::Azure if unbase64(&self.secret).is_none() => return Err("The key of the storage account can't be read. It is written in base64.".into()),
            Kind::Google => google::check(&self.secret)?,
            _ => {}
        }
        let classes = self.kind.row().2;
        if !self.class.is_empty() && !classes.contains(&&self.class[..]) {
            return Err(format!("\"class\" is one of {}, from which files can be read at once.", classes.join(", ")));
        }
        check_address(&self.endpoint(), allowed())?;
        match Host::read(&self.endpoint()) {
            Ok((_, path)) if path.contains('?') => Err("The endpoint is an address like https://s3.example.com.".into()),
            r => r.map(|_| ()),
        }
    }
}
/// Can a tier have this name?
fn check_name(name: &str) -> Res<()> {
    if name.is_empty() || name.len() > 32 || !name.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || b"-_".contains(&c)) {
        return bad("The name of a tier has 1 to 32 capital letters, digits, dashes and underscores, as COLD. Rules use it as their StorageClass.");
    }
    if NOT.contains(&name) {
        return bad(format!("{name} is a class of Amazon's with another meaning, so no tier can have this name."));
    }
    Ok(())
}

// ---- what is kept ----

fn kept(srv: &Server) -> Res<Option<String>> {
    let cat = srv.db.catalog()?;
    let u = cat.users.iter().find(|u| u.name == KEEPER && u.db == "$external");
    Ok(u.and_then(|u| Some(opt_str(get(&u.custom, KEEPS.field.as_bytes())?.v, KEEPS.secret)?.to_string())))
}
fn read_all(text: &str) -> Option<Vec<Tier>> {
    let mut d = vec![0; text.len() / 2];
    unhex(text.as_bytes(), &mut d).ok()?;
    validate_sent(&d).ok().filter(|x| x.len() == d.len())?;
    get(&d, b"tiers")?.items().map(|t| Tier::read(t.v)).collect()
}
/// All tiers.
pub fn all(srv: &Server) -> Res<Vec<Tier>> {
    kept(srv)?.map_or(Ok(vec![]), |t| read_all(&t).ok_or_else(|| fault(BAD_VALUE, "the settings of cheaper storage can't be read")))
}
fn keep(srv: &Server, tiers: &[Tier]) -> Res<()> {
    let there = srv.db.catalog()?.users.iter().any(|u| u.name == KEEPER && u.db == "$external");
    let all = doc(|o| o.raw(ARRAY, b"tiers", &V::array(tiers.iter().map(|t| V::own(DOC, doc(|o| t.write(o, true))))).b));
    let body = doc(|o| {
        o.str(if there { "updateUser" } else { "createUser" }, KEEPER);
        if !there {
            o.raw(ARRAY, b"roles", EMPTY);
        }
        let keeps = doc(|o| o.str(KEEPS.secret, &hex(&all)));
        o.doc("customData", &doc(|o| o.doc(KEEPS.field, &keeps)));
        o.str("$db", "$external");
    });
    let mut sess = run::own_session(srv);
    ask_for_key(srv, &mut sess, &body).map(|_| ())
}
/// The connections to the tiers, each with the settings that it was made for. Static, as settings.rs of events says.
static OPEN: LazyLock<Mutex<HashMap<String, Arc<Cloud>>>> = LazyLock::new(Mutex::default);
/// The tier with this name. None: there is none.
pub(super) fn cloud(srv: &Server, name: &str) -> Res<Option<Arc<Cloud>>> {
    let Some(t) = all(srv)?.into_iter().find(|t| t.name == name) else { return Ok(None) };
    let mut open = lock(&OPEN);
    if let Some(c) = open.get(name).filter(|c| c.tier == t) {
        return Ok(Some(c.clone()));
    }
    let c = Arc::new(Cloud::new(t).map_err(|e| fault(BAD_VALUE, e))?);
    open.insert(name.into(), c.clone());
    Ok(Some(c))
}

// ---- the command ----

/// Whoever has a tier tried waits no longer than this for each answer of it.
const TRIAL: Duration = Duration::from_secs(10);
const ACTIONS: [&str; 6] = ["create", "list", "update", "delete", "test", "takeOver"];

/// The command manageFileTiers. It tells no secret, not even to whoever has set it. Nothing that it doesn't understand passes silently.
pub fn command(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if part() != Part::None {
        return bad("Files can't be stored in a sharded cluster yet.");
    }
    if !cx.srv.auth {
        return bad("Without a sign-in anyone could have this server send its files elsewhere. Start it with --auth.");
    }
    let what = cx.arg.as_str().unwrap_or("");
    if !ACTIONS.contains(&what) {
        return bad(format!("manageFileTiers has to be one of: {}.", ACTIONS.join(", ")));
    }
    check_fields(cx.body, what)?;
    // (whoever sets one can have all files sent there)
    cx.need(On::Cluster, if what == "list" { "serverStatus" } else { "setParameter" })?;
    let by = cx.sess.users.first().map_or(String::new(), |u| u.0.clone());
    let body = cx.body;
    let Some(srv) = SERVER.get().and_then(Weak::upgrade) else { return bad("This server stores no files.") };
    let done = run::as_sender(cx, "manageFileTiers", |_, _, o| manage(&srv, what, &by, body, o))?;
    o.extend(done);
    Ok(())
}
fn check_fields(body: &[u8], what: &str) -> Res<()> {
    let made = matches!(what, "create" | "update");
    for e in iter(body).skip(1) {
        let fits = match e.key {
            b"name" => !matches!(what, "list" | "takeOver") && e.t == STR,
            b"kind" => what == "create" && e.t == STR,
            b"endpoint" | b"bucket" | b"prefix" | b"region" | b"id" | b"secret" | b"class" => made && e.t == STR,
            b"keepDays" => made && e.is_num(),
            b"lsid" | b"txnNumber" | b"writeConcern" | b"readConcern" | b"comment" | b"maxTimeMS" | b"apiVersion" | b"apiStrict" | b"apiDeprecationErrors" => true,
            k => matches!(k, b"$db" | b"$clusterTime" | b"$readPreference" | b"$client"),
        };
        if !fits {
            return bad(format!(
                "\"{}\" has no place in \"{what}\", or is wrong. A tier takes name, kind (\"s3\", \"google\", \"azure\"), bucket, prefix, endpoint, region, id, secret, class and keepDays. Its kind and its name stay as they are.",
                String::from_utf8_lossy(e.key)
            ));
        }
    }
    Ok(())
}
fn manage(srv: &Arc<Server>, what: &str, by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let mut files = Files::lasting(srv);
    if what == "list" {
        return list(srv, &mut files, o);
    }
    let name = opt_str(body, "name").unwrap_or("");
    let _alone = Changing::begin("tiers")?;
    let mut tiers = all(srv)?;
    let at = tiers.iter().position(|t| t.name == name);
    let there = || at.ok_or_else(|| fault(NO_SUCH_KEY, format!("There is no tier {name}.")));
    let done = match what {
        "create" => {
            check_name(name)?;
            if at.is_some() {
                return bad(format!("There is a tier {name} already."));
            }
            if tiers.len() >= MOST {
                return bad(format!("There can be {MOST} tiers."));
            }
            let Some(kind) = KINDS.iter().find(|k| Some(k.0) == opt_str(body, "kind")) else { return bad("\"kind\" is s3, google or azure.") };
            let mut t = Tier { name: name.into(), kind: kind.1, ..Tier::default() };
            t.set(body)?;
            left::prepare(&mut files)?;
            try_out(&t, None)?;
            tiers.push(t);
            "added"
        }
        "update" => {
            let t = &mut tiers[there()?];
            let was = t.endpoint();
            t.set(body)?;
            // (whoever may change a tier has not been told its secret, and another server would be shown what it opens)
            if t.endpoint() != was && opt_str(body, "secret").is_none_or(|s| s.trim().is_empty()) {
                return bad("The secret goes only to the address that it was given for. Send it again with the new one.");
            }
            // (whatever has changed: the files that are there have to be found there)
            try_out(t, left::one_of(&mut files, name)?)?;
            "changed"
        }
        "test" => {
            let r = try_out(&tiers[there()?], None);
            o.bool("works", r.is_ok());
            if let Err(e) = r {
                o.str("why", &e.msg);
            }
            return Ok(());
        }
        "takeOver" => {
            left::take_over(&mut files)?;
            mover::wake();
            say("files in cheaper storage belong to this server from now on", by);
            return Ok(());
        }
        _ => {
            let at = there()?;
            if left::is_used(&mut files, name)? {
                return bad(format!("There are files in the tier {name}, or what is left of some that were deleted. It can go when nothing is there any more."));
            }
            if let Some(b) = mover::bucket_that_uses(&mut files, name)? {
                return bad(format!("A rule of the bucket {b} moves files to the tier {name}. Change that rule first."));
            }
            tiers.remove(at);
            "removed"
        }
    };
    keep(srv, &tiers)?;
    mover::wake();
    say(&format!("the cheaper storage {name} was {done}"), by);
    Ok(())
}
fn say(what: &str, by: &str) {
    let by = if by.is_empty() { String::new() } else { format!(" by {by}") };
    report::say('I', "STORAGE", &format!("{what}{by}"));
}
fn list(srv: &Server, files: &mut Files, o: &mut Vec<u8>) -> Res<()> {
    let counts = left::counts(files)?;
    let one = |t: &Tier| {
        doc(|o| {
            t.write(o, false);
            o.str("address", &t.endpoint());
            let c = counts.get(&t.name).copied().unwrap_or_default();
            o.i64("files", c.files);
            o.i64("bytes", c.bytes);
            o.i64("leaving", c.leaving);
            if let Some((since, why)) = mover::trouble(&t.name) {
                o.doc(
                    "failing",
                    &doc(|o| {
                        o.date("since", since);
                        o.str("why", &why);
                    }),
                );
            }
        })
    };
    o.raw(ARRAY, b"tiers", &V::array(all(srv)?.iter().map(|t| V::own(DOC, one(t)))).b);
    o.bool("held", left::are_held(files)?);
    Ok(())
}
/// Puts a small object there, reads it and deletes it. `there`: a file that has to be there.
fn try_out(t: &Tier, there: Option<String>) -> Res<()> {
    let no = |doing: &str, e: io::Error| fault(BAD_VALUE, format!("{} can't be used: {doing}, {e}.", t.name));
    let mut c = Cloud::new(t.clone()).map_err(|e| fault(BAD_VALUE, e))?;
    c.patience = Some(TRIAL);
    let c = Arc::new(c);
    let (name, text) = (format!("kalkidb-test-{}", hex(&random_bytes::<8>())), b"KalkiDB can write here, and read.");
    c.put(&name, text.len() as u64, &mut |a, b| Ok(text[a as usize..b as usize].to_vec()), &mut |_| Ok(())).map_err(|e| no("when a test file was put there", e))?;
    let read = Reader::open(&c, &name, 8, text.len() as u64).and_then(Reader::all);
    let gone = c.delete(&name);
    if read.map_err(|e| no("when the test file was read", e))? != text[8..] {
        return bad(format!("{} can't be used: the test file came back with another content.", t.name));
    }
    gone.map_err(|e| no("when the test file was deleted", e))?;
    if let Some(name) = there {
        c.size(&name).map_err(|e| no("the files that were moved there before are not found", e))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tier() -> Tier {
        Tier { name: "COLD".into(), bucket: "box".into(), prefix: "a/".into(), region: "us-east-1".into(), id: "me".into(), secret: "x".into(), keep_days: 3, ..Tier::default() }
    }
    #[test]
    fn a_tier_comes_back() {
        assert_eq!(Tier::read(&doc(|o| tier().write(o, true))), Some(tier()));
        assert!(get(&doc(|o| tier().write(o, false)), b"secret").is_none());
        let kept = doc(|o| o.raw(ARRAY, b"tiers", &V::array([V::own(DOC, doc(|o| tier().write(o, true)))]).b));
        assert_eq!(read_all(&hex(&kept)), Some(vec![tier()]));
        assert_eq!(read_all("zz"), None);
    }
    #[test]
    fn what_can_be_set() {
        let set = |f: &dyn Fn(&mut Vec<u8>)| {
            let mut t = tier();
            t.set(&doc(f)).map(|_| t)
        };
        assert_eq!(set(&|o| o.str("prefix", "/x/y/")).unwrap().prefix, "x/y/");
        assert_eq!(set(&|o| o.str("prefix", "")).unwrap().endpoint(), "https://s3.us-east-1.amazonaws.com");
        assert_eq!(set(&|o| o.str("endpoint", "https://example.com:9000/")).unwrap().endpoint(), "https://example.com:9000");
        let bad: [(&str, &str); 9] =
            [("bucket", ""), ("bucket", "a/b"), ("secret", ""), ("id", "a b"), ("class", "GLACIER"), ("endpoint", "http://127.0.0.1:9/"), ("endpoint", "example.com"), ("endpoint", "https://a/?b"), ("region", "a.b/")];
        for (k, v) in bad {
            assert!(set(&|o| o.str(k, v)).is_err(), "{k}: {v}");
        }
        assert!(set(&|o| o.i32("keepDays", -1)).is_err());
        for name in ["", "cold", "GLACIER", "STANDARD", "A B"] {
            assert!(check_name(name).is_err(), "{name}");
        }
        assert!(check_name("STANDARD_IA").is_ok());
    }
}
