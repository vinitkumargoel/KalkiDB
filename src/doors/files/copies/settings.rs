//! The places that get copies of a bucket, and the command manageBucketCopies, with which scripts and the dashboard set them.
//!
//! A place stands in the document of the bucket: where it is, and the rules that say what it gets. S3's own setting, ?replication, has only
//! the rules, as it knows no other servers: it names a place by its ARN (doors/s3/replication.rs).
//!
//! The secret of the key there can't stand in that document, as whoever may read the database of the cards would see it. It is kept as the
//! secrets of S3 keys are: with a user of its own, whom nobody can sign in as, and nobody is shown it (storage/people.rs).
use super::remote::Remote;
use super::{NEWS, STATE, keeper, whole};
use crate::backups::vault::s3::Keys;
use crate::base::clock::now_ms;
use crate::base::cluster_part::{Part, part};
use crate::base::err::*;
use crate::base::hash::hex;
use crate::base::report;
use crate::commands::cmd::{Cx, Server, Session};
use crate::commands::rights::On;
use crate::doors::files::events::{self, post};
use crate::doors::files::{BUCKETS, COPIES, DB, Files, OBJECTS};
use crate::doors::keys::{Changing, ask_for_key};
use crate::network::proxies::Proxies;
use crate::doors::run;
use crate::doors::web_server::lock;
use crate::storage::people::KEEPS;
use crate::types::bson::*;
use std::sync::{Arc, OnceLock, Weak};

/// The users that keep the secrets: this and the id of the place.
const KEEPER: &str = "s3.copy.";
/// The server, for the command, which has only a reference to it.
pub(super) static SERVER: OnceLock<Weak<Server>> = OnceLock::new();
/// Addresses that are not public and may get copies all the same.
pub(super) static ALLOWED: OnceLock<Proxies> = OnceLock::new();
/// The field in the document of a bucket.
const FIELD: &str = "copies";
/// Each change of a file writes a mark for each of them.
const MOST: usize = 10;
/// As in S3.
const MOST_RULES: usize = 1000;
/// Held while places are changed, and while what belongs to none is cleared away.
pub(super) const CHANGES: &str = "copies of buckets";

pub(super) fn allowed() -> &'static Proxies {
    ALLOWED.get_or_init(Proxies::default)
}
/// Is this the user of a secret, and no S3 key?
pub fn is_keeper(user: &str) -> bool {
    user.starts_with(KEEPER)
}
/// Which files a place gets.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Rule {
    pub id: String,
    /// Of several rules that a file fits, the one with the highest number holds.
    pub priority: i64,
    pub on: bool,
    pub prefix: String,
    /// Only files that have all of these tags.
    pub tags: Vec<(String, String)>,
    /// What is deleted here is deleted there.
    pub deletes: bool,
    /// Files that were there before the rule are copied too.
    pub existing: bool,
    /// The place as whoever set the rule wrote it, if that is not its ARN.
    pub named: String,
}
/// A place that gets copies.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Target {
    pub id: String,
    /// https://host:port
    pub url: String,
    /// The bucket there.
    pub to: String,
    pub region: String,
    /// The id of the key there.
    pub key: String,
    /// Since when files are copied.
    pub since: i64,
    /// All files that were there before that have been compared, or are being compared now.
    pub whole: bool,
    /// What S3 calls the role: programs set it and want it back. It has no meaning here.
    pub role: String,
    /// The one with the highest priority first.
    pub rules: Vec<Rule>,
}
/// Those of a bucket. `d`: its document.
pub fn targets(d: &[u8]) -> Vec<Target> {
    get(d, FIELD.as_bytes()).filter(|t| t.t == ARRAY).iter().flat_map(|t| t.items()).filter_map(|t| Target::read(t.v)).collect()
}
fn text(d: &[u8], k: &str) -> String {
    opt_str(d, k).unwrap_or("").to_string()
}
impl Rule {
    fn read(d: &[u8]) -> Rule {
        let pair = |e: El| {
            let mut i = e.items().map(|x| x.as_str().unwrap_or("").to_string());
            Some((i.next()?, i.next()?))
        };
        let flag = |k| opt_bool(d, k, false);
        Rule {
            id: text(d, "id"),
            priority: opt_int(d, "priority", 0),
            on: flag("on"),
            prefix: text(d, "prefix"),
            tags: get(d, b"tags").iter().flat_map(|t| t.items()).filter_map(pair).collect(),
            deletes: flag("deletes"),
            existing: flag("existing"),
            named: text(d, "named"),
        }
    }
    fn write(&self, o: &mut Vec<u8>) {
        o.str("id", &self.id);
        o.i64("priority", self.priority);
        o.bool("on", self.on);
        o.str("prefix", &self.prefix);
        if !self.tags.is_empty() {
            o.raw(ARRAY, b"tags", &V::array(self.tags.iter().map(|(k, v)| V::array([V::str(k), V::str(v)]))).b);
        }
        o.bool("deletes", self.deletes);
        o.bool("existing", self.existing);
        if !self.named.is_empty() {
            o.str("named", &self.named);
        }
    }
}
impl Target {
    fn read(d: &[u8]) -> Option<Target> {
        let mut rules: Vec<Rule> = get(d, b"rules").iter().flat_map(|r| r.items()).map(|r| Rule::read(r.v)).collect();
        rules.sort_by_key(|r| -r.priority);
        Some(Target {
            id: opt_str(d, "id")?.into(),
            url: text(d, "url"),
            to: text(d, "to"),
            region: text(d, "region"),
            key: text(d, "accessKey"),
            since: get(d, b"since").map_or(0, |t| t.millis()),
            whole: opt_bool(d, "whole", false),
            role: text(d, "role"),
            rules,
        })
    }
    fn write(&self, o: &mut Vec<u8>) {
        for (k, v) in [("id", &self.id), ("url", &self.url), ("to", &self.to), ("region", &self.region), ("accessKey", &self.key)] {
            o.str(k, v);
        }
        o.date("since", self.since);
        o.bool("whole", self.whole);
        if !self.role.is_empty() {
            o.str("role", &self.role);
        }
        o.raw(ARRAY, b"rules", &V::array(self.rules.iter().map(|r| V::own(DOC, doc(|o| r.write(o))))).b);
    }
    /// The name under which S3's own setting knows it.
    pub fn arn(&self) -> String {
        format!("arn:kalkidb:replication::{}:{}", self.id, self.to)
    }
    /// Is anything copied there now? What changes while all rules are off is still marked, so that it can be caught up on.
    pub fn is_on(&self) -> bool {
        self.rules.iter().any(|r| r.on)
    }
    /// Can a file with this name be one that goes there? (Its tags may change.)
    pub(super) fn may_want(&self, key: &str) -> bool {
        self.rules.iter().any(|r| key.starts_with(&r.prefix))
    }
    /// The rule that holds for a file. `tags`: None if it is gone, as nobody knows them any more.
    pub(super) fn rule_for(&self, key: &str, tags: Option<&[(String, String)]>) -> Option<&Rule> {
        self.rules.iter().find(|r| r.on && key.starts_with(&r.prefix) && tags.map_or(r.tags.is_empty(), |has| r.tags.iter().all(|t| has.contains(t))))
    }
    /// What all names begin with that its rules are about.
    pub(super) fn prefix(&self) -> &str {
        let mut all = self.rules.iter().map(|r| &r.prefix[..]);
        let first = all.next().unwrap_or("");
        all.fold(first, |a, b| {
            let n = a.char_indices().zip(b.chars()).take_while(|((_, x), y)| x == y).last().map_or(0, |((i, x), _)| i + x.len_utf8());
            &a[..n]
        })
    }
    /// A way to it. An error says what is missing.
    pub(super) fn remote(&self, srv: &Server) -> Result<Remote, String> {
        let secret = secret(srv, &self.id).ok().flatten().ok_or("The secret of its key is not here, as after a restore. Enter the key again.")?;
        Remote::new(&self.url, &self.to, &self.region, Keys::given(&self.key, &secret))
    }
}
/// What can't be so. None: these rules are fine.
pub(super) fn wrong(rules: &[Rule]) -> Option<String> {
    if rules.len() > MOST_RULES {
        return Some(format!("There can be {MOST_RULES} rules."));
    }
    for (i, r) in rules.iter().enumerate() {
        if r.prefix.len() > 1024 {
            return Some("A key has at most 1024 bytes, and so has its beginning.".into());
        }
        if r.id.chars().count() > 255 || rules[..i].iter().any(|x| x.id == r.id) {
            return Some("The id of a rule has at most 255 letters, and no two rules have the same.".into());
        }
        if let Err(e) = crate::doors::files::tags::check(&r.tags, crate::doors::files::tags::OF_FILE) {
            return Some(e.msg);
        }
        if r.deletes && !r.tags.is_empty() {
            return Some("A rule for files with a tag can't copy deletes: a file that is gone has no tags any more.".into());
        }
    }
    None
}

// ---- the secrets ----

fn secret(srv: &Server, id: &str) -> Res<Option<String>> {
    let (cat, name) = (srv.db.catalog()?, format!("{KEEPER}{id}"));
    let u = cat.users.iter().find(|u| u.name == name && u.db == "$external");
    Ok(u.and_then(|u| Some(opt_str(get(&u.custom, KEEPS.field.as_bytes())?.v, KEEPS.secret)?.to_string())))
}
fn keep_secret(srv: &Arc<Server>, id: &str, secret: &str) -> Res<()> {
    let name = format!("{KEEPER}{id}");
    let there = srv.db.catalog()?.users.iter().any(|u| u.name == name && u.db == "$external");
    let body = doc(|o| {
        o.str(if there { "updateUser" } else { "createUser" }, &name);
        if !there {
            o.raw(ARRAY, b"roles", EMPTY);
        }
        o.doc("customData", &doc(|o| o.doc(KEEPS.field, &doc(|o| o.str(KEEPS.secret, secret)))));
        o.str("$db", "$external");
    });
    ask_for_key(srv, &mut run::own_session(srv), &body).map(|_| ())
}
/// Forgets the secrets of all places but these.
pub(super) fn forget_secrets(srv: &Arc<Server>, but: &[String]) -> Res<()> {
    let gone: Vec<String> = srv.db.catalog()?.users.iter().filter(|u| u.db == "$external").filter_map(|u| u.name.strip_prefix(KEEPER)).filter(|id| !but.iter().any(|b| b == id)).map(String::from).collect();
    for id in gone {
        let body = doc(|o| {
            o.str("dropUser", &format!("{KEEPER}{id}"));
            o.str("$db", "$external");
        });
        ask_for_key(srv, &mut run::own_session(srv), &body)?;
    }
    Ok(())
}

// ---- S3's own setting ----

/// The rules of all places of a bucket, each with its place, the one with the highest priority first.
pub fn rules_of(all: &[Target]) -> Vec<(&Target, &Rule)> {
    let mut rules: Vec<_> = all.iter().flat_map(|t| t.rules.iter().map(move |r| (t, r))).collect();
    rules.sort_by_key(|(_, r)| -r.priority);
    rules
}
/// Puts these rules in the place of all that a bucket has, each for the place with this id. Places without a rule stay, and get nothing
/// more. An error with BAD_VALUE says what is wrong with them.
pub fn set_rules(files: &mut Files, bucket: &str, role: &str, new: Vec<(String, Rule)>) -> Res<()> {
    let _alone = Changing::begin(CHANGES)?;
    let mut all = targets(&of_bucket(files, bucket)?);
    let names: Vec<Rule> = new.iter().map(|(_, r)| r.clone()).collect();
    if let Some(why) = wrong(&names) {
        return bad(why);
    }
    let mut compare = vec![];
    for t in &mut all {
        let old = std::mem::take(&mut t.rules);
        t.rules = new.iter().filter(|(to, _)| *to == t.id).map(|(_, r)| r.clone()).collect();
        t.rules.sort_by_key(|r| -r.priority);
        t.role = if t.rules.is_empty() { String::new() } else { role.into() };
        // files that a rule wants and none has wanted before
        let had = |r: &Rule| old.iter().any(|o| o.existing && o.on && r.prefix.starts_with(&o.prefix) && (o.tags.is_empty() || o.tags == r.tags));
        if t.rules.iter().any(|r| r.on && r.existing && !had(r)) {
            t.whole = true;
            compare.push(t.id.clone());
        }
        if old.is_empty() && !t.rules.is_empty() {
            t.since = now_ms();
        }
    }
    keep(files, bucket, &all)?;
    for id in compare {
        whole::begin(files, &id)?;
        keeper::renew(&id);
    }
    tell();
    Ok(())
}

// ---- the command ----

const ACTIONS: [&str; 6] = ["create", "list", "update", "test", "compare", "delete"];

/// The command manageBucketCopies.
pub fn command(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if part() != Part::None {
        return bad("Files can't be stored in a sharded cluster yet.");
    }
    if !cx.srv.auth {
        return bad("Without a sign-in anyone could have this server send files elsewhere. Start it with --auth.");
    }
    let what = cx.arg.as_str().unwrap_or("");
    if !ACTIONS.contains(&what) {
        return bad(format!("manageBucketCopies has to be one of: {}.", ACTIONS.join(", ")));
    }
    check_fields(cx.body, what)?;
    let by = cx.sess.users.first().map_or(String::new(), |u| u.0.clone());
    let body = cx.body;
    let Some(srv) = SERVER.get().and_then(Weak::upgrade) else { return bad("This server copies no files.") };
    let done = run::as_sender(cx, "manageBucketCopies", |_, sess, o| manage(&srv, sess, what, &by, body, o))?;
    o.extend(done);
    Ok(())
}
fn check_fields(body: &[u8], what: &str) -> Res<()> {
    let made = matches!(what, "create" | "update");
    for e in iter(body).skip(1) {
        let fits = match e.key {
            b"bucket" => e.t == STR,
            b"id" => !matches!(what, "create" | "list") && e.t == STR,
            b"url" | b"to" => what == "create" && e.t == STR,
            b"region" | b"accessKey" | b"secretKey" | b"prefix" => made && e.t == STR,
            b"deletes" => made && e.t == BOOL,
            b"existing" => what == "create" && e.t == BOOL,
            b"on" => what == "update" && e.t == BOOL,
            b"lsid" | b"txnNumber" | b"writeConcern" | b"readConcern" | b"comment" | b"maxTimeMS" | b"apiVersion" | b"apiStrict" | b"apiDeprecationErrors" => true,
            k => matches!(k, b"$db" | b"$clusterTime" | b"$readPreference" | b"$client"),
        };
        if !fits {
            return bad(format!(
                "\"{}\" has no place in \"{what}\", or is wrong. \"create\" takes bucket, url, to (the bucket there), accessKey, secretKey, region, prefix, deletes and existing; \"update\" takes id, accessKey, secretKey, region, prefix, deletes and on; the others take bucket and id.",
                String::from_utf8_lossy(e.key)
            ));
        }
    }
    Ok(())
}
/// Does what the command says, if this session may.
fn manage(srv: &Arc<Server>, sess: &mut Session, what: &str, by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    // (whoever has files sent elsewhere has to be allowed to read and to change them all)
    let need: &[(On, &str)] = if what == "list" { &[(On::Ns(DB, BUCKETS), "find")] } else { &[(On::Db(""), "insert"), (On::Db(""), "update"), (On::Db(""), "remove"), (On::Ns(DB, OBJECTS), "find")] };
    run::with_rights(srv, sess, body, DB, |cx| if need.iter().all(|(on, act)| cx.may(on, act)) { Ok(()) } else { err(UNAUTHORIZED, "Your user may not do this with files.") })?;
    let mut files = Files::new(srv);
    let bucket = opt_str(body, "bucket");
    if what == "list" {
        return list(&mut files, bucket, o);
    }
    let Some(bucket) = bucket else { return bad("\"bucket\" has to say which bucket.") };
    let id = opt_str(body, "id").unwrap_or("");
    if what == "test" {
        let all = targets(&of_bucket(&mut files, bucket)?);
        let why = all[at(&all, id)?].remote(srv).and_then(|r| r.test()).err();
        o.bool("reached", why.is_none());
        if let Some(w) = why {
            o.str("why", &w);
        }
        return Ok(());
    }
    let _alone = Changing::begin(CHANGES)?;
    let mut all = targets(&of_bucket(&mut files, bucket)?);
    let done = match what {
        "create" => {
            let new = create(srv, &mut files, bucket, &all, body)?;
            o.str("id", &new.id);
            o.str("arn", &new.arn());
            let (id, whole) = (new.id.clone(), new.whole);
            all.push(new);
            keep(&mut files, bucket, &all)?;
            if whole {
                whole::begin(&mut files, &id)?;
            }
            "added"
        }
        "update" => {
            let i = at(&all, id)?;
            change(srv, &mut files, &mut all[i], body)?;
            keep(&mut files, bucket, &all)?;
            "changed"
        }
        "compare" => {
            let i = at(&all, id)?;
            if !all[i].is_on() {
                return bad("Copying is switched off there. Switch it on first.");
            }
            all[i].whole = true;
            keep(&mut files, bucket, &all)?;
            whole::begin(&mut files, id)?;
            "compared anew"
        }
        _ => {
            all.remove(at(&all, id)?);
            keep(&mut files, bucket, &all)?;
            "removed"
        }
    };
    keeper::renew(id);
    let by = if by.is_empty() { String::new() } else { format!(" by {by}") };
    report::say('I', "STORAGE", &format!("bucket {bucket}: a server that gets copies of its files was {done}{by}"));
    Ok(())
}
fn at(all: &[Target], id: &str) -> Res<usize> {
    all.iter().position(|t| t.id == id).ok_or_else(|| fault(NO_SUCH_KEY, "This bucket has no copy with this id."))
}
fn create(srv: &Arc<Server>, files: &mut Files, bucket: &str, all: &[Target], body: &[u8]) -> Res<Target> {
    let given = |k: &str, why: &str| opt_str(body, k).map(str::trim).filter(|s| !s.is_empty()).map(String::from).ok_or_else(|| fault(BAD_VALUE, format!("\"{k}\" has to say {why}.")));
    let url = given("url", "where the other server is, as https://files.example.com")?.trim_end_matches('/').to_string();
    let to = given("to", "which bucket there gets the files")?;
    let (key, hush) = (given("accessKey", "the id of a key of the other server")?, given("secretKey", "the secret of that key")?);
    if all.len() >= MOST {
        return bad(format!("A bucket can be copied to {MOST} places."));
    }
    if !crate::doors::s3::is_name(&to) {
        return bad("\"to\" is no name of a bucket: 3 to 63 small letters, digits, dots and dashes.");
    }
    if all.iter().any(|t| t.url == url && t.to == to) {
        return bad("This bucket is copied to that place already.");
    }
    post::check_for(&url, allowed(), "--bucketCopiesTo and the addresses that may get copies").map_err(|e| fault(BAD_VALUE, e))?;
    let (region, existing) = (opt_str(body, "region").map(str::trim).filter(|r| !r.is_empty()).unwrap_or("us-east-1").to_string(), opt_bool(body, "existing", true));
    key_fits(&key, &region)?;
    let rule = Rule { id: format!("copy-to-{to}"), priority: 1, on: true, prefix: text(body, "prefix"), deletes: opt_bool(body, "deletes", false), existing, ..Rule::default() };
    if let Some(why) = wrong(std::slice::from_ref(&rule)) {
        return bad(why);
    }
    let t = Target { id: hex(&random_bytes::<6>()), url, to, region, key, since: now_ms(), whole: existing, role: String::new(), rules: vec![rule] };
    Remote::new(&t.url, &t.to, &t.region, Keys::given(&t.key, &hush)).and_then(|r| r.test()).map_err(|e| fault(BAD_VALUE, e))?;
    of_bucket(files, bucket)?;
    prepare(files)?;
    keep_secret(srv, &t.id, &hush)?;
    Ok(t)
}
/// These go into headers.
fn key_fits(key: &str, region: &str) -> Res<()> {
    let fits = |s: &str| s.len() <= 256 && s.bytes().all(|c| c.is_ascii_graphic() && c != b'/' && c != b',');
    if fits(key) && fits(region) { Ok(()) } else { bad("The id of a key and a region have only letters, digits and signs of ASCII, and no slash or comma.") }
}
fn change(srv: &Arc<Server>, files: &mut Files, t: &mut Target, body: &[u8]) -> Res<()> {
    let sent = |k: &str| opt_str(body, k).map(str::trim).filter(|s| !s.is_empty()).map(String::from);
    let (key, hush, region) = (sent("accessKey"), sent("secretKey"), sent("region"));
    if key.is_some() || hush.is_some() || region.is_some() {
        let hush = match hush {
            Some(h) => h,
            None if key.is_none() => secret(srv, &t.id)?.ok_or_else(|| fault(BAD_VALUE, "The secret of the key is not here. Send it as \"secretKey\"."))?,
            None => return bad("\"secretKey\" has to say the secret of the new key."),
        };
        (t.key, t.region) = (key.unwrap_or(std::mem::take(&mut t.key)), region.unwrap_or(std::mem::take(&mut t.region)));
        key_fits(&t.key, &t.region)?;
        Remote::new(&t.url, &t.to, &t.region, Keys::given(&t.key, &hush)).and_then(|r| r.test()).map_err(|e| fault(BAD_VALUE, e))?;
        keep_secret(srv, &t.id, &hush)?;
    }
    let (prefix, deletes) = (opt_str(body, "prefix"), get(body, b"deletes").map(|_| opt_bool(body, "deletes", false)));
    if t.rules.is_empty() {
        // (S3's own setting has taken its rules away)
        t.rules.push(Rule { id: format!("copy-to-{}", t.to), priority: 1, existing: true, ..Rule::default() });
        t.since = now_ms();
    }
    if prefix.is_some() || deletes.is_some() {
        let [r] = &mut t.rules[..] else { return bad("This place has several rules, which were set with S3's own setting. Change them there: PutBucketReplication.") };
        let wider = prefix.is_some_and(|p| !p.starts_with(&r.prefix));
        r.prefix = prefix.unwrap_or(&r.prefix).to_string();
        r.deletes = deletes.unwrap_or(r.deletes);
        if let Some(why) = wrong(std::slice::from_ref(r)) {
            return bad(why);
        }
        if wider && r.existing {
            t.whole = true;
            whole::begin(files, &t.id)?;
        }
    }
    if get(body, b"on").is_some() {
        let on = opt_bool(body, "on", true);
        t.rules.iter_mut().for_each(|r| r.on = on);
    }
    Ok(())
}
/// The keeper reads the settings anew.
fn tell() {
    lock(&STATE).changed = true;
    NEWS.notify_all();
}
fn of_bucket(files: &mut Files, bucket: &str) -> Res<Vec<u8>> {
    files.bucket(bucket)?.ok_or_else(|| fault(NS_NOT_FOUND, format!("There is no bucket {bucket}.")))
}
/// Copiers look for the marks of their place in the order of their numbers, and a new primary for the highest number.
fn prepare(files: &mut Files) -> Res<()> {
    let index = |name: &str, keys: &[&str]| {
        V::own(
            DOC,
            doc(|o| {
                o.doc("key", &doc(|o| keys.iter().for_each(|k| o.i32(k, 1))));
                o.str("name", name);
            }),
        )
    };
    events::write(files, |o| {
        o.str("createIndexes", COPIES);
        o.raw(ARRAY, b"indexes", &V::array([index("to", &["t", "n"]), index("number", &["n"])]).b);
    })?;
    Ok(())
}
fn keep(files: &mut Files, bucket: &str, all: &[Target]) -> Res<()> {
    let list = (!all.is_empty()).then(|| V::own(ARRAY, V::array(all.iter().map(|t| V::own(DOC, doc(|o| t.write(o))))).b.into_owned()));
    if files.set_bucket(bucket, FIELD, list)? { Ok(()) } else { err(NS_NOT_FOUND, format!("There is no bucket {bucket}.")) }
}
/// All places of all buckets, each with its bucket.
pub(super) fn everywhere(files: &mut Files) -> Res<Vec<(String, Target)>> {
    let r = files.ask(|o| {
        o.str("find", BUCKETS);
        o.doc("filter", &doc(|o| o.doc(FIELD, &doc(|o| o.bool("$exists", true)))));
        o.doc("projection", &doc(|o| o.i32(FIELD, 1)));
        o.i32("batchSize", 100_000);
        o.bool("singleBatch", true);
    })?;
    let mut all = vec![];
    for d in get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()) {
        all.extend(targets(d.v).into_iter().map(|t| (text(d.v, "_id"), t)));
    }
    Ok(all)
}
fn list(files: &mut Files, bucket: Option<&str>, o: &mut Vec<u8>) -> Res<()> {
    let all: Vec<_> = match bucket {
        Some(b) => targets(&of_bucket(files, b)?).into_iter().map(|t| (b.to_string(), t)).collect(),
        None => everywhere(files)?,
    };
    let mut shown = vec![];
    for (name, t) in all {
        let waiting = keeper::waiting(files, &t.id)?;
        let whole = whole::seen(files, &t.id)?;
        shown.push(V::own(
            DOC,
            doc(|o| {
                o.str("bucket", &name);
                t.write(o);
                o.str("arn", &t.arn());
                o.bool("on", t.is_on());
                o.i64("waiting", waiting);
                if let Some(n) = whole {
                    o.i64("compared", n);
                }
                keeper::about(&t.id, o);
            }),
        ));
    }
    o.raw(ARRAY, b"copies", &V::array(shown).b);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rule(id: &str, priority: i64, prefix: &str) -> Rule {
        Rule { id: id.into(), priority, prefix: prefix.into(), on: true, ..Rule::default() }
    }
    #[test]
    fn a_place_comes_back() {
        let r = Rule { tags: vec![("a.$".into(), "b".into())], existing: true, named: "arn:x".into(), ..rule("r", 2, "in/") };
        let t = Target { id: "7".into(), url: "https://a".into(), to: "bbb".into(), region: "eu".into(), key: "K".into(), since: 5, whole: true, role: "x".into(), rules: vec![r, Rule { deletes: true, ..rule("q", 1, "") }] };
        let whole = doc(|o| t.write(o));
        assert_eq!(targets(&doc(|o| o.raw(ARRAY, FIELD.as_bytes(), &V::array([V::own(DOC, whole)]).b))), [t]);
        assert_eq!(targets(EMPTY), []);
    }
    #[test]
    fn the_rule_with_the_highest_priority_holds() {
        let tag = vec![("a".to_string(), "1".to_string())];
        let tagged = Rule { tags: tag.clone(), ..rule("tagged", 9, "in/") };
        let t = Target { rules: vec![tagged, rule("in", 5, "in/"), Rule { on: false, ..rule("off", 4, "out/") }], ..Target::default() };
        let of = |k: &str, tags: Option<&[(String, String)]>| t.rule_for(k, tags).map(|r| r.id.clone());
        assert_eq!(of("in/x", Some(&tag)).as_deref(), Some("tagged"));
        assert_eq!((of("in/x", Some(&[])).as_deref(), of("in/x", None).as_deref()), (Some("in"), Some("in")));
        assert_eq!((of("out/x", Some(&[])), of("y", None)), (None, None));
        // (what a rule that is off would copy is marked all the same)
        assert!(t.may_want("out/x") && !t.may_want("y"));
        assert_eq!(t.prefix(), "");
        assert_eq!(Target { rules: vec![rule("a", 1, "in/ü/a"), rule("b", 1, "in/ü/b")], ..Target::default() }.prefix(), "in/ü/");
    }
    #[test]
    fn rules_are_checked() {
        assert!(wrong(&[rule("a", 1, ""), rule("b", 1, "")]).is_none());
        assert!(wrong(&[rule("a", 1, ""), rule("a", 2, "")]).is_some());
        assert!(wrong(&[rule("a", 1, &"x".repeat(1025))]).is_some());
        assert!(wrong(&[Rule { deletes: true, tags: vec![("a".into(), "".into())], ..rule("a", 1, "") }]).is_some());
    }
}
