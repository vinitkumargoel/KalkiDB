//! What an agent is and may do. keys.rs says what every key has. Rights are those of the agent's role; what they can't say (hidden fields,
//! what it has to ask for, limits) is here, and the tools see to it.
use super::changes;
use crate::base::err::*;
use crate::commands::cmd::{Server, Session};
use crate::doors::keys::{Key, Kind, Limit, can_open, check_db, is_closed, limits_from, limits_of, put_limits};
use crate::storage::people::User;
use crate::storage::store::{Catalog, TEMP};
use crate::types::bson::*;

pub static KIND: Kind = Kind { user: "agent.", key: "kalki_", field: "agent", gone: "There is no such agent any more." };
const MOST_ACCESS: usize = 200;
const MOST_HIDDEN: usize = 100;

/// Whether an agent may do something.
#[derive(Clone, Copy, PartialEq, PartialOrd, Eq, Ord, Debug)]
pub enum Mode {
    Off,
    /// Only what a person has approved.
    Ask,
    Allow,
}
const MODES: [(&str, Mode); 3] = [("off", Mode::Off), ("ask", Mode::Ask), ("allow", Mode::Allow)];
/// What an agent may read: a collection, or a whole database, without some of the fields. And what it may change there.
pub struct Access {
    pub db: String,
    /// None: all collections, also later ones.
    pub coll: Option<String>,
    pub hide: Vec<String>,
    /// It may not read it at all, whatever is said of the database.
    pub closed: bool,
    /// One for each of changes::ACTS.
    pub acts: [Mode; 5],
}
const LIMITS: [Limit; 6] = [
    Limit { name: "seconds", what: "seconds for a call", least: 1, usual: 10, most: 300 },
    Limit { name: "docs", what: "documents in an answer", least: 1, usual: 100, most: 1000 },
    Limit { name: "kb", what: "kilobytes in an answer", least: 1, usual: 256, most: 4096 },
    Limit { name: "minute", what: "calls in a minute", least: 1, usual: 60, most: 600 },
    Limit { name: "once", what: "calls at a time", least: 1, usual: 2, most: 8 },
    Limit { name: "writes", what: "documents changed by a call", least: 1, usual: 100, most: 1000 },
];
pub struct Agent {
    pub key: Key,
    pub access: Vec<Access>,
    /// It may see how the server does, and what is slow.
    pub perf: bool,
    /// It may read the server's log.
    pub log: bool,
    /// It sees the values in slow queries too.
    pub values: bool,
    /// It may read large collections from one end to the other.
    pub scans: bool,
    limits: [i64; 6],
}
/// Collections that the server makes for itself: what it knows of the others, and what is to become one of them in a moment. What is said
/// of that one, such as its hidden fields, would not count for it before it has its name.
fn is_inner(coll: &str) -> bool {
    coll.starts_with("system.") || coll.starts_with(TEMP)
}
/// Is one of these paths the other, or inside it?
pub fn overlap(a: &str, b: &str) -> bool {
    within(a, b) || within(b, a)
}
/// Is `a` the same as `b`, or inside it?
fn within(a: &str, b: &str) -> bool {
    a.strip_prefix(b).is_some_and(|r| r.is_empty() || r.starts_with('.'))
}
impl Agent {
    /// None: an ordinary user.
    pub fn of(u: &User) -> Option<Agent> {
        let d = KIND.settings(u)?;
        let [perf, log, values, scans] = switches(d);
        Some(Agent { key: Key::of(&KIND, u, d)?, access: accesses(d), perf, log, values, scans, limits: limits_of(&LIMITS, d) })
    }
    /// The one that has this key, whether or not it may come in.
    pub fn find(cat: &Catalog, key: &str) -> Option<Agent> {
        KIND.find(cat, key).and_then(Agent::of)
    }
    pub fn with_id(cat: &Catalog, id: &str) -> Res<Agent> {
        KIND.user(cat, id).ok().and_then(Agent::of).map_or_else(|| err(USER_NOT_FOUND, KIND.gone), Ok)
    }
    /// A new one, which may do nothing yet, and its key.
    pub fn new(owner: &str) -> (Agent, String) {
        let (key, secret) = Key::new(&KIND, owner);
        (Agent { key, access: vec![], perf: false, log: false, values: false, scans: false, limits: [0; 6] }, secret)
    }
    fn to_doc(&self) -> Vec<u8> {
        doc(|o| {
            self.key.put(o);
            self.put_settings(o);
        })
    }
    /// What the dashboard shows as well.
    pub fn put_settings(&self, o: &mut Vec<u8>) {
        let list = self.access.iter().map(|a| {
            V::own(
                DOC,
                doc(|o| {
                    o.str("db", &a.db);
                    if let Some(c) = &a.coll {
                        o.str("coll", c);
                    }
                    o.raw(ARRAY, b"hide", &V::array(a.hide.iter().map(|h| V::str(h))).b);
                    if a.closed {
                        o.bool("closed", true);
                    }
                    let word = |m: Mode| MODES.iter().find(|x| x.1 == m).map_or("off", |x| x.0);
                    o.doc("may", &doc(|o| changes::ACTS.iter().zip(a.acts).for_each(|(k, m)| o.str(k, word(m)))));
                }),
            )
        });
        o.raw(ARRAY, b"access", &V::array(list).b);
        for (k, v) in [("perf", self.perf), ("log", self.log), ("values", self.values), ("scans", self.scans), ("stopped", self.key.stopped)] {
            o.bool(k, v);
        }
        put_limits(&LIMITS, self.limits, o);
    }
    /// Takes the settings as the page sends them.
    pub fn set(&mut self, d: &[u8]) -> Res<()> {
        self.key.set(d)?;
        self.access = accesses(d);
        if self.access.len() > MOST_ACCESS {
            return bad(format!("An agent can have at most {MOST_ACCESS} entries of what it may read."));
        }
        self.access.iter().try_for_each(|x| check_access(x, &self.access))?;
        [self.perf, self.log, self.values, self.scans] = switches(d);
        self.limits = limits_from(&LIMITS, d)?;
        Ok(())
    }
    pub fn save(&self, srv: &Server, sess: &mut Session, new: bool, from: Option<&[u8]>) -> Res<()> {
        self.key.save(srv, sess, new, &self.privileges(), &self.to_doc(), from)
    }
    pub fn seconds(&self) -> i64 {
        self.limits[0]
    }
    pub fn docs(&self) -> i64 {
        self.limits[1]
    }
    pub fn bytes(&self) -> usize {
        self.limits[2] as usize * 1024
    }
    pub fn minute(&self) -> i64 {
        self.limits[3]
    }
    pub fn once(&self) -> i64 {
        self.limits[4]
    }
    /// Documents that one call may change.
    pub fn writes(&self) -> i64 {
        self.limits[5]
    }
    /// The fields it must not see of this collection. None: it must not see any of it.
    pub fn sees(&self, db: &str, coll: &str) -> Option<Vec<&str>> {
        if is_closed(db) || is_inner(coll) {
            return None;
        }
        let mut all = self.access.iter().filter(|a| a.db == db && a.coll.as_ref().is_none_or(|c| c == coll)).peekable();
        all.peek()?;
        if self.access.iter().any(|a| a.closed && a.db == db && a.coll.as_deref() == Some(coll)) {
            return None;
        }
        let mut hide: Vec<&str> = all.flat_map(|a| a.hide.iter().map(|h| &h[..h.len().min(number_in(h).unwrap_or(h.len()))])).collect();
        // a path and one inside it can't both be taken out
        hide.sort_unstable();
        hide.dedup();
        let whole: Vec<&str> = hide.iter().copied().filter(|h| !hide.iter().any(|o| o != h && within(h, o))).collect();
        Some(whole)
    }
    /// Is something said of this very collection, and not only of its database?
    pub fn names(&self, db: &str, coll: &str) -> bool {
        self.access.iter().any(|a| a.db == db && a.coll.as_deref() == Some(coll))
    }
    /// Is anything of this collection hidden from it, which it could otherwise read?
    pub fn hides(&self, db: &str, coll: &str) -> bool {
        // (what a time series is kept in)
        let coll = coll.strip_prefix("system.buckets.").unwrap_or(coll);
        self.access.iter().any(|a| a.db == db && a.coll.as_ref().is_none_or(|c| c == coll) && (a.closed || !a.hide.is_empty()))
    }
    pub fn hides_any(&self) -> bool {
        self.access.iter().any(|a| a.closed || !a.hide.is_empty())
    }
    /// May it do this (a place in changes::ACTS) to this collection? What is said of the collection counts more than what is said of its
    /// database. Where something is hidden nothing can be changed, because the answers would tell of it.
    pub fn may_change(&self, db: &str, coll: &str, act: usize) -> Mode {
        if self.sees(db, coll).is_none_or(|hide| !hide.is_empty()) {
            return Mode::Off;
        }
        let here = |own: bool| self.access.iter().filter(move |a| a.db == db && if own { a.coll.as_deref() == Some(coll) } else { a.coll.is_none() }).filter_map(|a| a.acts.get(act).copied()).min();
        here(true).or(here(false)).unwrap_or(Mode::Off)
    }
    /// Is there anything where it may do this?
    pub fn changes(&self, act: usize) -> bool {
        self.access.iter().any(|a| a.acts.get(act).is_some_and(|m| *m != Mode::Off))
    }
    /// The privileges of its role. What it has to ask for is not among them: whoever approves it uses their own.
    fn privileges(&self) -> Vec<u8> {
        let acts = |o: &mut Vec<u8>, list: &[&str]| o.raw(ARRAY, b"actions", &V::array(list.iter().map(|a| V::str(a))).b);
        let on = self.access.iter().filter(|a| !a.closed).map(|a| {
            doc(|o| {
                o.doc(
                    "resource",
                    &doc(|o| {
                        o.str("db", &a.db);
                        o.str("collection", a.coll.as_deref().unwrap_or(""));
                    }),
                );
                let mut can = vec!["find", "listIndexes", "collStats"];
                if a.coll.is_none() {
                    can.push("listCollections");
                }
                for (m, rights) in a.acts.iter().zip([&["insert"][..], &["update"], &["remove"], &["createCollection", "createIndex"], &[]]) {
                    if *m == Mode::Allow {
                        can.extend(rights);
                    }
                }
                acts(o, &can);
            })
        });
        let mut own = vec![];
        if self.perf {
            own.extend(["serverStatus", "inprog", "replSetGetStatus"]);
        }
        if self.log {
            own.push("getLog");
        }
        let own = (!own.is_empty()).then(|| {
            doc(|o| {
                o.doc("resource", &doc(|o| o.bool("cluster", true)));
                acts(o, &own);
            })
        });
        V::array(on.chain(own).map(|d| V::own(DOC, d))).b.into_owned()
    }
}
/// Where the path up to a place in an array ends, if it names one. Keys from before this was refused can have such a path, of which
/// everything from there on is hidden.
fn number_in(path: &str) -> Option<usize> {
    path.match_indices('.').map(|x| x.0).find(|i| path[i + 1..].split('.').next().is_some_and(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit())))
}
fn accesses(d: &[u8]) -> Vec<Access> {
    let one = |e: El| {
        let hide = get(e.v, b"hide").iter().flat_map(|h| h.items()).filter_map(|h| h.as_str().map(str::to_string)).collect();
        let may = opt_doc(e.v, "may");
        let acts = changes::ACTS.map(|k| opt_str(may, k).and_then(|w| MODES.iter().find(|m| m.0 == w)).map_or(Mode::Off, |m| m.1));
        Some(Access { db: opt_str(e.v, "db")?.into(), coll: opt_str(e.v, "coll").map(str::to_string), hide, closed: opt_bool(e.v, "closed", false), acts })
    };
    get(d, b"access").filter(|a| a.t == ARRAY).iter().flat_map(|a| a.items()).filter(|e| e.t == DOC).filter_map(one).collect()
}
/// perf, log, values and scans, in this order.
fn switches(d: &[u8]) -> [bool; 4] {
    ["perf", "log", "values", "scans"].map(|k| opt_bool(d, k, false))
}
/// Checks one of the entries. `all` of them count, because a field may be hidden in one and the change allowed in another.
fn check_access(x: &Access, all: &[Access]) -> Res<()> {
    check_db(&x.db)?;
    if is_closed(&x.db) {
        return bad(format!("{} belongs to the server itself. No agent can read it.", x.db));
    }
    if let Some(c) = x.coll.as_ref().filter(|c| !can_open(c)) {
        return bad(format!("\"{c}\" is no name of a collection that an agent can read."));
    }
    let wrong = |h: &&String| h.len() > 200 || h.chars().any(char::is_control) || h.split('.').any(|p| p.is_empty() || p.starts_with('$'));
    if let Some(h) = x.hide.iter().find(wrong) {
        return bad(format!("\"{h}\" is no name of a field."));
    }
    if let Some(h) = x.hide.iter().find(|h| number_in(h).is_some()) {
        return bad(format!("\"{h}\" has a number in it. Single items of an array can't be hidden: leave the number out, and the field is hidden in all of them, or hide the whole array."));
    }
    if x.hide.len() > MOST_HIDDEN {
        return bad(format!("At most {MOST_HIDDEN} fields can be hidden in one entry."));
    }
    if x.closed && (x.coll.is_none() || !x.hide.is_empty() || x.acts.iter().any(|m| *m != Mode::Off)) {
        return bad("Only a collection can be closed to an agent, which then can do nothing there.");
    }
    if x.acts[4] == Mode::Allow {
        return bad("Dropping something can't be undone, so an agent always has to ask for it.");
    }
    let hides = |y: &Access| !y.hide.is_empty() && y.db == x.db && (y.coll.is_none() || x.coll.is_none() || y.coll == x.coll);
    // (a whole database may have single collections with hidden fields, which then stay as they are)
    if x.acts.iter().any(|m| *m != Mode::Off) && all.iter().any(|y| hides(y) && (x.coll.is_some() || y.coll.is_none())) {
        let name = x.coll.as_ref().map_or(x.db.clone(), |c| format!("{}.{c}", x.db));
        return bad(format!("{name} has hidden fields, so an agent can only read it. Show all of its fields, or let it change nothing there."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doors::keys::tests::{some, user_of};
    fn sees(access: &[(&str, Option<&str>, &[&str])]) -> Agent {
        let access = access.iter().map(|(db, coll, hide)| Access { db: db.to_string(), coll: coll.map(str::to_string), hide: hide.iter().map(|h| h.to_string()).collect(), closed: false, acts: [Mode::Off; 5] }).collect();
        Agent { key: some(&KIND), access, perf: true, log: false, values: false, scans: true, limits: [1, 2, 3, 4, 5, 6] }
    }
    #[test]
    fn what_an_agent_sees() {
        let a = sees(&[("shop", None, &["card.number", "card"]), ("shop", Some("users"), &["mail", "cards"]), ("admin", None, &[]), ("x", Some("y"), &[])]);
        assert_eq!(a.sees("shop", "orders"), Some(vec!["card"]));
        assert_eq!(a.sees("shop", "users"), Some(vec!["card", "cards", "mail"]));
        assert_eq!(a.sees("x", "y"), Some(vec![]));
        for (db, coll) in [("x", "z"), ("shop2", "orders"), ("admin", "users"), ("shop", "system.views"), ("shop", "tmp.agg_out.1-2"), ("SHOP", "orders")] {
            assert!(a.sees(db, coll).is_none(), "{db}.{coll}");
        }
        // (a key of an earlier version)
        let b = sees(&[("shop", None, &["card.0.number", "a.b.12", "a.b.c1"])]);
        assert_eq!(b.sees("shop", "orders"), Some(vec!["a.b", "card"]));
        assert!(overlap("a.b", "a") && overlap("a", "a.b") && overlap("a", "a") && !overlap("ab", "a") && !overlap("a.b", "a.c"));
    }
    #[test]
    fn what_an_agent_changes() {
        use Mode::*;
        let mut a = sees(&[("shop", None, &[]), ("shop", Some("orders"), &[]), ("shop", Some("users"), &["mail"]), ("shop", Some("orders"), &[])]);
        a.access[0].acts = [Allow, Allow, Ask, Off, Ask];
        a.access[1].acts = [Ask, Off, Allow, Off, Off];
        a.access[2].acts = [Allow; 5];
        a.access[3].acts = [Allow, Allow, Allow, Off, Off];
        let all = |a: &Agent, c: &str| [0, 1, 2, 3, 4].map(|i| a.may_change("shop", c, i));
        // the collection's own words count, the strictest of them, and nothing changes where something is hidden
        assert_eq!(all(&a, "other"), [Allow, Allow, Ask, Off, Ask]);
        assert_eq!(all(&a, "orders"), [Ask, Off, Allow, Off, Off]);
        assert_eq!(all(&a, "users"), [Off; 5]);
        assert_eq!((a.may_change("admin", "x", 0), a.may_change("shop", "system.views", 0).min(a.may_change("shop", "tmp.agg_out.1-2", 0)), a.may_change("shop", "other", 9)), (Off, Off, Off));
        let b = Agent { access: accesses(&a.to_doc()), ..sees(&[]) };
        assert_eq!(all(&b, "other"), all(&a, "other"));
        // rights are only for what needs no approval
        a.access.truncate(1);
        let rights = crate::types::show::json(&El { t: ARRAY, key: b"", v: &a.privileges() });
        assert!(rights.contains("\"update\"") && !rights.contains("remove") && !rights.contains("drop") && !rights.contains("create"), "{rights}");
    }
    #[test]
    fn settings_come_back() {
        let a = sees(&[("shop", Some("users"), &["mail"])]);
        let u = user_of(&a.key, &a.to_doc());
        let b = Agent::of(&u).unwrap();
        assert!(b.to_doc() == a.to_doc() && b.key.user == [3; 16] && b.key.expired() && b.sees("shop", "users") == Some(vec!["mail"]));
        // whatever is missing is not allowed
        let none = Agent::of(&user_of(&a.key, EMPTY)).unwrap();
        assert!(none.key.stopped && !none.perf && !none.log && !none.scans && none.access.is_empty());
        assert!(Agent::of(&User { db: "admin".into(), ..u }).is_none());
    }
}
