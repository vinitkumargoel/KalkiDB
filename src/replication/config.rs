//! The configuration of a replica set: read, checked as MongoDB does, and written back with every default filled in.
use crate::base::cluster_part::Part;
use crate::base::cluster_part::part;
use crate::base::err::*;
use crate::network::peer::host_port;
use crate::types::bson::*;

const MAX_MEMBERS: usize = 50;
const MAX_VOTERS: usize = 7;

/// The last term there can be. The log keeps no more than 32 bits of it.
pub const MOST_TERM: i64 = u32::MAX as i64;
/// The last version that a member reads. Every change needs a higher one than the one before, also those that the servers make themselves.
const MOST_VERSION: i64 = i32::MAX as i64;
/// From here on, forced changes go on in the smallest steps.
const MOST_ASKED: i64 = MOST_VERSION - 10_000;
/// A client may go up to this version at once, and so leaves enough of them for all that follows.
const MOST_GIVEN: i64 = 1 << 30;
/// Past that one, it may go on by so many.
const MOST_MORE: i64 = 1000;

/// The version that a configuration gets when a client gives it this one. `old`: the one that it follows, or 0. Whatever a client gives,
/// later changes have to stay possible.
pub fn next_version(given: i64, old: i64, force: bool) -> Res<i64> {
    if given > MOST_GIVEN.max(old + MOST_MORE).min(MOST_VERSION) {
        return err(NEW_REPLICA_SET_CONFIGURATION_INCOMPATIBLE, format!("the version {given} of the configuration is too far past {old}, the one that it follows: later changes would have no higher one left. It may be {} at most", MOST_GIVEN.max(old + MOST_MORE).min(MOST_VERSION)));
    }
    if !force {
        return Ok(given);
    }
    let v = given.max(old);
    let far = v + 10_000 + (rd32(&random_bytes::<4>()) % 90_000) as i64;
    Ok(if far <= MOST_ASKED { far } else { (v + 1).min(MOST_VERSION) })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub id: i64,
    pub host: String,
    pub arbiter: bool,
    pub build_indexes: bool,
    pub hidden: bool,
    pub priority: f64,
    pub tags: Vec<(String, String)>,
    pub delay: i64,
    pub votes: i64,
    /// It has been added, but does not have the data yet: neither its vote nor its absence counts until then.
    pub fresh: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub name: String,
    pub version: i64,
    /// The term it was made in; -1 after a forced change.
    pub term: i64,
    pub members: Vec<Member>,
    pub journal: bool,
    pub chaining: bool,
    /// Milliseconds.
    pub heartbeat: i64,
    pub heartbeat_timeout: i64,
    pub election_timeout: i64,
    pub catch_up: i64,
    pub takeover: i64,
    /// Named write concerns: for each tag, on how many of its values a write has to be.
    pub modes: Vec<(String, Vec<(String, i64)>)>,
    pub id: Option<[u8; 12]>,
    /// It is the set of a cluster's config servers.
    pub keeps: bool,
}

fn no<T>(m: impl Into<String>) -> Res<T> {
    err(INVALID_REPLICA_SET_CONFIG, m)
}
fn number(e: &El, name: &str, least: i64, most: i64) -> Res<i64> {
    if !e.is_num() {
        return no(format!("Expected a number, got value of type {} for field {name}", type_name(e.t)));
    }
    let shown = || crate::types::show::json(e);
    let n = e.as_f64();
    if n.is_nan() || n < least as f64 {
        return no(if least == 1 && name != "protocolVersion" {
            format!("BSON field '{name}' value must be > 0, actual value '{}'", shown())
        } else {
            format!("BSON field '{name}' value must be >= {least}, actual value '{}'", shown())
        });
    }
    if n > most as f64 {
        return no(format!("BSON field '{name}' value must be <= {most}, actual value '{}'", shown()));
    }
    Ok(n as i64)
}
fn flag(e: &El, field: &str) -> Res<bool> {
    if e.t != BOOL && !e.is_num() {
        return no(format!("BSON field '{field}' is the wrong type '{}', expected types '[bool, long, int, decimal, double]'", type_name(e.t)));
    }
    Ok(e.truthy())
}
fn text(e: &El, field: &str) -> Res<String> {
    e.as_str().map(|s| s.to_string()).ok_or(()).or_else(|_| no(format!("BSON field '{field}' is the wrong type '{}', expected type 'string'", type_name(e.t))))
}
fn object<'a>(e: &El<'a>, field: &str) -> Res<&'a [u8]> {
    if e.t != DOC { no(format!("BSON field '{field}' is the wrong type '{}', expected type 'object'", type_name(e.t))) } else { Ok(e.v) }
}
impl Member {
    /// `kept`: it comes from this server's own disk, where an older version may have let something stand that is refused now.
    fn parse(d: &[u8], kept: bool) -> Res<Member> {
        let mut m = Member { id: -1, host: String::new(), arbiter: false, build_indexes: true, hidden: false, priority: 1.0, tags: vec![], delay: 0, votes: 1, fresh: false };
        let mut odd = false;
        for k in ["_id", "host"] {
            if get(d, k.as_bytes()).is_none() {
                return no(format!("BSON field 'MemberConfig.{k}' is missing but a required field"));
            }
        }
        for e in iter(d) {
            match e.key {
                b"_id" => {
                    if !e.is_num() {
                        return no(format!("Expected a number, got value of type {} for field _id", type_name(e.t)));
                    }
                    m.id = e.as_i64().unwrap_or(e.as_f64() as i64);
                    if m.id < 0 {
                        return no(format!("_id field value of {} can't be a negative number", m.id));
                    }
                }
                b"host" => {
                    let h = text(&e, "MemberConfig.host")?;
                    let (a, p) = host_port(&h)?;
                    m.host = if a.contains(':') { format!("[{a}]:{p}") } else { format!("{a}:{p}") };
                }
                b"arbiterOnly" => m.arbiter = flag(&e, "MemberConfig.arbiterOnly")?,
                b"buildIndexes" => m.build_indexes = flag(&e, "MemberConfig.buildIndexes")?,
                b"hidden" => m.hidden = flag(&e, "MemberConfig.hidden")?,
                b"priority" if kept && e.as_f64().is_nan() => odd = true,
                b"priority" => {
                    number(&e, "priority", 0, 1000)?;
                    m.priority = e.as_f64();
                }
                b"votes" => m.votes = number(&e, "votes", 0, 1)?,
                b"secondaryDelaySecs" => m.delay = number(&e, "secondaryDelaySecs", 0, 366 * 86400)?,
                b"newlyAdded" => m.fresh = flag(&e, "MemberConfig.newlyAdded")?,
                b"tags" => {
                    for t in iter(object(&e, "MemberConfig.tags")?) {
                        let k = String::from_utf8_lossy(t.key).into_owned();
                        let Some(v) = t.as_str() else { return Err(Err { code: INVALID_REPLICA_SET_CONFIG, msg: format!("tags.{k} field has non-string value of type {}", type_name(t.t)), extra: b"plain".to_vec() }) };
                        m.tags.push((k, v.into()));
                    }
                }
                k => return no(format!("BSON field 'MemberConfig.{}' is an unknown field.", String::from_utf8_lossy(k))),
            }
        }
        if m.arbiter {
            if m.votes == 0 {
                return no("Arbiter must vote (cannot have 0 votes)");
            }
            m.priority = 0.0;
        }
        if odd && (m.votes == 0 || m.delay > 0 || m.hidden || !m.build_indexes) {
            m.priority = 0.0;
        }
        let why = [(m.votes == 0, "non-voting (votes:0)"), (m.delay > 0, "secondaryDelaySecs is used"), (m.hidden, "hidden=true"), (!m.build_indexes, "buildIndexes=false")];
        if m.priority > 0.0
            && let Some((_, w)) = why.iter().find(|w| w.0)
        {
            return no(format!("priority must be 0 when {w}"));
        }
        Ok(m)
    }
    fn put(&self, o: &mut Vec<u8>) {
        o.int("_id", self.id);
        o.str("host", &self.host);
        o.bool("arbiterOnly", self.arbiter);
        o.bool("buildIndexes", self.build_indexes);
        o.bool("hidden", self.hidden);
        o.f64("priority", self.priority);
        let t = o.begin_el(DOC, b"tags");
        self.tags.iter().for_each(|(k, v)| o.str(k, v));
        o.end(t);
        o.i64("secondaryDelaySecs", self.delay);
        o.int("votes", self.votes);
        if self.fresh {
            o.bool("newlyAdded", true);
        }
    }
    pub fn electable(&self) -> bool {
        !self.arbiter && !self.fresh && self.priority > 0.0
    }
    /// Does its vote count?
    pub fn vote(&self) -> bool {
        self.votes > 0 && !self.fresh
    }
}
impl Config {
    /// Reads and checks a configuration.
    pub fn parse(d: &[u8]) -> Res<Config> {
        let c = Config::read(d)?;
        c.check()?;
        Ok(c)
    }
    /// Reads a configuration whose members may not make sense together.
    pub fn read(d: &[u8]) -> Res<Config> {
        Config::read_for(d, Some(part()))
    }
    /// Reads what a data directory holds, whatever kind of server it was made by. One that goes on with it asks `fits` as well.
    pub fn stored(d: &[u8]) -> Res<Config> {
        let c = Config::read_for(d, None)?;
        c.check_members()?;
        Ok(c)
    }
    /// Does it say of its members what this kind of server is? Config servers and others can't be in one set.
    pub fn fits(&self, part: Part) -> Res<()> {
        match (self.keeps, part == Part::Config) {
            (true, false) => no("Nodes being used for config servers must be started with the --configsvr flag"),
            (false, true) => no("Nodes started with the --configsvr flag must have configsvr:true in their config"),
            _ => Ok(()),
        }
    }
    fn read_for(d: &[u8], part: Option<Part>) -> Res<Config> {
        let mut c = Config {
            name: String::new(),
            version: 1,
            term: -1,
            members: vec![],
            journal: true,
            chaining: true,
            heartbeat: 2000,
            heartbeat_timeout: 10_000,
            election_timeout: 10_000,
            catch_up: -1,
            takeover: 30_000,
            modes: vec![],
            id: None,
            keeps: false,
        };
        for k in ["_id", "members"] {
            if get(d, k.as_bytes()).is_none() {
                return no(format!("BSON field 'ReplSetConfig.{k}' is missing but a required field"));
            }
        }
        for e in iter(d) {
            match e.key {
                b"_id" => c.name = text(&e, "ReplSetConfig._id")?,
                b"version" if part.is_none() && e.as_f64() > MOST_VERSION as f64 => c.version = MOST_ASKED - 1_000_000, // as older versions could leave it
                b"version" => c.version = number(&e, "version", 1, MOST_VERSION)?,
                b"term" => c.term = number(&e, "term", -1, MOST_TERM)?,
                b"protocolVersion" => _ = number(&e, "protocolVersion", 1, 1)?,
                b"writeConcernMajorityJournalDefault" => c.journal = flag(&e, "ReplSetConfig.writeConcernMajorityJournalDefault")?,
                b"configsvr" => {
                    c.keeps = flag(&e, "ReplSetConfig.configsvr")?;
                    if c.keeps {
                        part.map_or(Ok(()), |p| c.fits(p))?;
                    }
                }
                b"members" => {
                    if e.t != ARRAY {
                        return no(format!("BSON field 'ReplSetConfig.members' is the wrong type '{}', expected type 'array'", type_name(e.t)));
                    }
                    for m in iter(e.v) {
                        if m.t != DOC {
                            return no(format!("BSON field 'ReplSetConfig.members.{}' is the wrong type '{}', expected type 'object'", String::from_utf8_lossy(m.key), type_name(m.t)));
                        }
                        c.members.push(Member::parse(m.v, part.is_none()).map_err(|mut x| {
                            if x.extra.is_empty() {
                                x.msg = format!("member: {} :: caused by :: {}", crate::types::show::json(&m), x.msg);
                            }
                            x.extra.clear();
                            x
                        })?);
                    }
                }
                b"settings" => c.settings(object(&e, "ReplSetConfig.settings")?)?,
                k => return no(format!("BSON field 'ReplSetConfig.{}' is an unknown field.", String::from_utf8_lossy(k))),
            }
        }
        for (name, need) in &c.modes {
            for (tag, n) in need {
                let have = c.tag_values(tag, |_| true);
                if have < *n as usize {
                    return no(format!("Tag set {name} cannot be satisfied: {n} values of the tag '{tag}' are needed, but the members have {have}"));
                }
            }
        }
        Ok(c)
    }
    fn settings(&mut self, d: &[u8]) -> Res<()> {
        const MOST: i64 = i32::MAX as i64;
        for e in iter(d) {
            match e.key {
                b"chainingAllowed" => self.chaining = flag(&e, "ReplSetConfigSettings.chainingAllowed")?,
                b"heartbeatIntervalMillis" => self.heartbeat = number(&e, "heartbeatIntervalMillis", 1, MOST)?,
                b"heartbeatTimeoutSecs" => self.heartbeat_timeout = number(&e, "heartbeatTimeoutSecs", 1, MOST)? * 1000,
                b"electionTimeoutMillis" => self.election_timeout = number(&e, "electionTimeoutMillis", 1, MOST)?,
                b"catchUpTimeoutMillis" => self.catch_up = number(&e, "catchUpTimeoutMillis", -1, MOST)?,
                b"catchUpTakeoverDelayMillis" => self.takeover = number(&e, "catchUpTakeoverDelayMillis", -1, MOST)?,
                b"getLastErrorModes" => {
                    for m in iter(object(&e, "ReplSetConfigSettings.getLastErrorModes")?) {
                        let name = String::from_utf8_lossy(m.key).into_owned();
                        if m.t != DOC {
                            return no(format!("Expected 'getLastErrorModes.{name}' to be an object, not {}", type_name(m.t)));
                        }
                        let mut need = vec![];
                        for t in iter(m.v) {
                            let tag = String::from_utf8_lossy(t.key).into_owned();
                            match t.as_i64().filter(|n| *n > 0) {
                                Some(n) => need.push((tag, n)),
                                None => return no(format!("Value for getLastErrorModes.{name}.{tag} must be positive")),
                            }
                        }
                        self.modes.push((name, need));
                    }
                }
                b"getLastErrorDefaults" => {
                    let w = object(&e, "ReplSetConfigSettings.getLastErrorDefaults")?;
                    if get(w, b"w").is_some_and(|w| w.as_i64() != Some(1)) || opt_int(w, "wtimeout", 0) != 0 || opt_bool(w, "j", false) {
                        return no("Fields must be missing or have default values: getLastErrorDefaults is no longer supported; use setDefaultRWConcern");
                    }
                }
                b"replicaSetId" => match e.v.try_into() {
                    Ok(id) if e.t == OID => self.id = Some(id),
                    _ => return no(format!("BSON field 'ReplSetConfigSettings.replicaSetId' is the wrong type '{}', expected type 'objectId'", type_name(e.t))),
                },
                _ => {} // MongoDB doesn't mind
            }
        }
        Ok(())
    }
    /// Do the members make sense together?
    pub fn check(&self) -> Res<()> {
        // here, so that replSetReconfig cannot store what would not be read at the next start
        self.fits(part())?;
        self.check_members()
    }
    fn check_members(&self) -> Res<()> {
        let n = self.members.len();
        if n == 0 || n > MAX_MEMBERS {
            return no(format!("Replica set configuration contains {n} members, but must have at least 1 and no more than  {MAX_MEMBERS}"));
        }
        if self.name.is_empty() {
            return no("Replica set configuration must have non-empty _id field");
        }
        if self.heartbeat >= self.election_timeout {
            return no(format!("electionTimeoutMillis ({}) must be greater than heartbeatIntervalMillis ({}) to allow at least one heartbeat before the election timeout expires", self.election_timeout, self.heartbeat));
        }
        for (i, a) in self.members.iter().enumerate() {
            for (j, b) in self.members.iter().enumerate().skip(i + 1) {
                if a.id == b.id {
                    return no(format!("Found two member configurations with same _id field, members.{i}._id == members.{j}._id == MemberId({})", a.id));
                }
                if a.host == b.host {
                    return no(format!("Found two member configurations with same host field, members.{i}.host == members.{j}.host == {}", a.host));
                }
            }
        }
        let local = |h: &str| h.starts_with("localhost:") || h.starts_with("127.") || h.starts_with("[::1]");
        let near = self.members.iter().filter(|m| local(&m.host)).count();
        if near != 0 && near != n {
            return no(format!("Either all host names in a replica set configuration must be localhost references, or none must be; found {near} out of {n}"));
        }
        let votes = self.members.iter().filter(|m| m.votes > 0).count();
        if votes == 0 || votes > MAX_VOTERS {
            return no(format!("Replica set configuration contains {votes} voting members, but must be at least 1 and no more than {MAX_VOTERS}"));
        }
        if self.members.iter().any(|m| m.arbiter && !m.tags.is_empty()) {
            return no("Cannot set tags on arbiters.");
        }
        // (also while it is new: a server has to be able to read whatever its set has, or it could not even be given another one)
        if !self.members.iter().any(|m| !m.arbiter && m.priority > 0.0) {
            return no("Replica set configuration must contain at least one non-arbiter member with priority > 0");
        }
        Ok(())
    }
    /// Refuses members that config servers can't have: what a cluster knows has to be on each of them as soon as on the others. Only for a new
    /// configuration, as one that is in force has to be readable.
    pub fn suits(&self, part: Part) -> Res<()> {
        for m in self.members.iter().filter(|_| part == Part::Config) {
            let what = [(m.arbiter, "an arbiter"), (m.delay > 0, "a member with secondaryDelaySecs"), (!m.build_indexes, "a member with buildIndexes: false")];
            if let Some((_, what)) = what.iter().find(|w| w.0) {
                return err(NEW_REPLICA_SET_CONFIGURATION_INCOMPATIBLE, format!("config servers can't have {what}, as {} would be", m.host));
            }
        }
        Ok(())
    }
    /// Could one of these members be primary, as things are? `up`: is the one at this place there? For a change that is about to be made.
    pub fn can_lead(&self, up: impl Fn(usize, &Member) -> bool) -> Res<()> {
        let led = self.members.iter().enumerate().filter(|(_, m)| m.electable());
        if led.clone().next().is_none() {
            return err(NEW_REPLICA_SET_CONFIGURATION_INCOMPATIBLE, "No member could be primary: new ones, and those with a new address that are not the same server, have to get the data first. Leave a member with priority > 0 that has it, and change that once the others are secondaries");
        }
        if !led.clone().any(|(i, m)| up(i, m)) {
            let names: Vec<&str> = led.map(|(_, m)| &m.host[..]).collect();
            return err(NODE_NOT_FOUND, format!("No member that is there could be primary: only {} could, and can't be reached", names.join(", ")));
        }
        Ok(())
    }
    /// With an arbiter among few members a majority may be out of reach for writes. Those that say nothing are confirmed by one member then.
    /// Members whose vote is yet to count are in this already: the set is not thin because one of them is replaced.
    pub fn is_thin(&self) -> bool {
        let votes = self.members.iter().filter(|m| m.votes > 0);
        let (all, arbiters) = (votes.clone().count(), votes.filter(|m| m.arbiter).count());
        arbiters > 0 && all - arbiters <= all / 2 + 1
    }
    /// Members with a vote that `old` lacks have to get the data first, except arbiters, which have none. Until the primary sees that
    /// they do, they count like members without a vote; so do those that had no vote until now. A forced change is made where a majority is
    /// lost, and all votes in it count. `others`: ids under which there is another server than before. What a client sends says nothing of this.
    pub fn welcome(&mut self, old: &Config, force: bool, others: &[i64]) {
        for m in &mut self.members {
            let was = old.members.iter().find(|x| x.id == m.id);
            m.fresh = !force && m.votes > 0 && !m.arbiter && (others.contains(&m.id) || was.is_none_or(|w| w.fresh || w.votes == 0));
        }
    }
    /// What clients are shown.
    pub fn shown(&self) -> Vec<u8> {
        let mut c = self.clone();
        c.members.iter_mut().for_each(|m| m.fresh = false);
        c.to_doc()
    }
    pub fn to_doc(&self) -> Vec<u8> {
        let mut o = vec![];
        let d = o.begin();
        o.str("_id", &self.name);
        o.int("version", self.version);
        o.int("term", self.term);
        let a = o.begin_el(ARRAY, b"members");
        for (i, m) in self.members.iter().enumerate() {
            let x = o.begin_el(DOC, &idx(i));
            m.put(&mut o);
            o.end(x);
        }
        o.end(a);
        o.i64("protocolVersion", 1);
        if self.keeps {
            o.bool("configsvr", true);
        }
        o.bool("writeConcernMajorityJournalDefault", self.journal);
        let s = o.begin_el(DOC, b"settings");
        o.bool("chainingAllowed", self.chaining);
        o.int("heartbeatIntervalMillis", self.heartbeat);
        o.int("heartbeatTimeoutSecs", self.heartbeat_timeout / 1000);
        o.int("electionTimeoutMillis", self.election_timeout);
        o.int("catchUpTimeoutMillis", self.catch_up);
        o.int("catchUpTakeoverDelayMillis", self.takeover);
        let m = o.begin_el(DOC, b"getLastErrorModes");
        for (name, need) in &self.modes {
            let x = o.begin_el(DOC, name.as_bytes());
            need.iter().for_each(|(k, n)| o.int(k, *n));
            o.end(x);
        }
        o.end(m);
        let g = o.begin_el(DOC, b"getLastErrorDefaults");
        o.i32("w", 1);
        o.i32("wtimeout", 0);
        o.end(g);
        if let Some(id) = &self.id {
            o.raw(OID, b"replicaSetId", id);
        }
        o.end(s);
        o.end(d);
        o
    }
    /// How many values a tag has among the members at the places that `which` picks.
    pub(super) fn tag_values(&self, tag: &str, which: impl Fn(usize) -> bool) -> usize {
        let picked = self.members.iter().enumerate().filter(|(i, _)| which(*i)).flat_map(|(_, m)| &m.tags);
        let mut v: Vec<&str> = picked.filter(|t| t.0 == tag).map(|t| &t.1[..]).collect();
        v.sort_unstable();
        v.dedup();
        v.len()
    }
    fn ids_of_voters(&self) -> Vec<i64> {
        self.members.iter().filter(|m| m.vote()).map(|m| m.id).collect()
    }
    pub fn voters(&self) -> usize {
        self.members.iter().filter(|m| m.vote()).count()
    }
    /// Votes needed to win.
    pub fn majority(&self) -> usize {
        self.voters() / 2 + 1
    }
    /// Members a write has to be on to count as on a majority.
    pub fn write_majority(&self) -> usize {
        self.majority().min(self.members.iter().filter(|m| m.vote() && !m.arbiter).count())
    }
    /// Which configuration is the newer one.
    pub fn newer(&self, than: &Config) -> bool {
        self.newer_than(than.version, than.term)
    }
    /// The same for one that is known by its version and term only.
    pub fn newer_than(&self, version: i64, term: i64) -> bool {
        if self.term == term || self.term == -1 || term == -1 { self.version > version } else { self.term > term }
    }
    /// The id that the set was given when it began: sets can have the same name. In a message it is `setId`.
    pub fn put_id(&self, o: &mut Vec<u8>) {
        if let Some(id) = &self.id {
            o.raw(OID, b"setId", id);
        }
    }
    /// Is another set meant by a message with this id?
    pub fn is_other(&self, id: Option<&[u8]>) -> bool {
        self.id.is_some_and(|own| id.is_some_and(|id| id != own))
    }
    /// Checks a change made with replSetReconfig.
    pub fn may_follow(&self, old: &Config, force: bool, others: &[i64]) -> Res<()> {
        let no = |m: String| err(NEW_REPLICA_SET_CONFIGURATION_INCOMPATIBLE, m);
        if self.id.is_some() && old.id.is_some() && self.id != old.id {
            let h = |c: &Config| crate::base::hash::hex(&c.id.unwrap());
            return no(format!("New and old configurations differ in replica set ID; old was {}, and new is {}", h(old), h(self)));
        }
        if !force && !self.newer(old) {
            return no(format!(
                "New replica set configuration version and term must be greater than old, but {{version: {}, term: {}}} is not greater than {{version: {}, term: {}}} for replica set {}",
                self.version, self.term, old.version, old.term, self.name
            ));
        }
        for m in &self.members {
            let was = old.members.iter().find(|x| x.id == m.id);
            if let Some(was) = was {
                if was.arbiter != m.arbiter {
                    return no(format!("New and old configurations differ in the setting of the arbiterOnly field for member {}; to make this change, remove then re-add the member", m.host));
                }
                if was.build_indexes != m.build_indexes {
                    return no(format!("New and old configurations differ in the setting of the buildIndexes field for member {}; to make this change, remove then re-add the member", m.host));
                }
            }
            if let Some(o) = old.members.iter().find(|x| x.host == m.host && x.id != m.id) {
                return no(format!(
                    "New and old configurations both have members with host of {} but in the new configuration the _id field is {} and in the old configuration it is {} for replica set {}",
                    m.host, m.id, o.id, self.name
                ));
            }
        }
        if !force {
            // two majorities that need not share a member could both decide. (Another server under the id of an old one is another voter)
            let (a, b) = (self.ids_of_voters(), old.ids_of_voters());
            let (came, went) = (a.iter().filter(|x| !b.contains(x) || others.contains(x)).count(), b.iter().filter(|x| !a.contains(x) || others.contains(x)).count());
            if came + went > 1 {
                return no(if others.is_empty() {
                    "Non force replica set reconfig can only add or remove at most 1 voting member.".into()
                } else {
                    "Non force replica set reconfig can only add or remove at most 1 voting member. A new address counts as one more and one less, unless the same server answers at the old and at the new one: give one member a new address at a time, and take out an arbiter before you add the new one.".into()
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn doc(members: &[(i32, &str, i32)]) -> Vec<u8> {
        let mut o = vec![];
        let d = o.begin();
        o.str("_id", "rs");
        let a = o.begin_el(ARRAY, b"members");
        for (i, m) in members.iter().enumerate() {
            let x = o.begin_el(DOC, &idx(i));
            o.i32("_id", m.0);
            o.str("host", m.1);
            o.i32("votes", m.2);
            o.i32("priority", m.2);
            o.end(x);
        }
        o.end(a);
        o.end(d);
        o
    }
    #[test]
    fn a_config_survives_being_written_and_read() {
        let c = Config::parse(&doc(&[(0, "a:1", 1), (3, "b", 0)])).unwrap();
        assert_eq!(c.members[1].host, "b:27017");
        assert_eq!(Config::parse(&c.to_doc()).unwrap(), c);
    }
    #[test]
    fn a_new_member_counts_once_it_has_the_data() {
        let old = Config::parse(&doc(&[(0, "a:1", 1), (1, "b:1", 1), (2, "c:1", 1)])).unwrap();
        let mut c = Config::parse(&doc(&[(0, "a:1", 1), (1, "b:1", 1), (2, "c:1", 1), (3, "d:1", 1), (4, "e:1", 1)])).unwrap();
        c.version = 2;
        c.welcome(&old, false, &[]);
        assert!(c.members.iter().map(|m| m.fresh).eq([false, false, false, true, true]) && c.majority() == 2 && !c.members[3].electable());
        assert!(c.may_follow(&old, false, &[]).is_ok()); // no majority changes, however many come
        assert_eq!(Config::parse(&c.to_doc()).unwrap(), c);
        assert!(!Config::parse(&c.shown()).unwrap().members[3].fresh);
        let mut next = Config::parse(&c.shown()).unwrap(); // as a client sends it back
        next.welcome(&c, false, &[]);
        assert!(next.members[3].fresh && !next.members[0].fresh);
        next.members[3].fresh = false;
        next.version = 3;
        assert!(next.may_follow(&c, false, &[]).is_ok() && next.majority() == 3);
        next.members[4].fresh = false;
        assert!(next.may_follow(&c, false, &[]).is_err());
        let mut moved = Config::parse(&doc(&[(0, "x:1", 1), (1, "y:1", 1), (2, "z:1", 1)])).unwrap();
        moved.version = 2;
        moved.welcome(&old, false, &[]);
        assert!(moved.voters() == 3 && moved.may_follow(&old, false, &[]).is_ok());
        // other servers behind the same ids: one may come, and counts once it has the data
        moved.welcome(&old, false, &[2]);
        assert!(moved.voters() == 2 && moved.may_follow(&old, false, &[2]).is_ok() && moved.can_lead(|i, _| i == 1).is_ok() && moved.can_lead(|i, _| i == 2).is_err());
        moved.welcome(&old, false, &[1, 2]);
        assert!(moved.may_follow(&old, false, &[1, 2]).is_err());
        // an arbiter has nothing to get, and would count at once
        let with = |host: &str| {
            let mut c = Config::parse(&doc(&[(0, "a:1", 1), (1, "b:1", 1), (2, host, 1)])).unwrap();
            (c.members[2].arbiter, c.members[2].priority, c.version) = (true, 0.0, 2 - (host == "c:1") as i64);
            c
        };
        assert!(with("z:1").may_follow(&with("c:1"), false, &[2]).is_err() && with("z:1").may_follow(&with("c:1"), false, &[]).is_ok());
        // what nobody could lead can still be read, and a forced change helps
        let mut lone = Config::parse(&doc(&[(7, "n:1", 1)])).unwrap();
        lone.welcome(&old, false, &[]);
        assert!(lone.can_lead(|_, _| true).is_err() && Config::stored(&lone.to_doc()).unwrap() == lone);
        let was = lone.clone();
        lone.welcome(&was, true, &[]);
        assert!(lone.can_lead(|_, _| true).is_ok());
    }
    #[test]
    fn what_is_no_number_is_refused_but_read_from_the_disk() {
        let of = |priority: f64, votes: i32| {
            crate::types::bson::doc(|o| {
                o.str("_id", "rs");
                o.i64("version", if votes == 1 { 1 } else { i64::MAX });
                let m = |id: i32, votes: i32, priority: f64| {
                    crate::types::bson::doc(|o| {
                        o.i32("_id", id);
                        o.str("host", &format!("h{id}:1"));
                        o.i32("votes", votes);
                        o.f64("priority", priority);
                    })
                };
                let all = [m(0, 1, 1.0), m(1, votes, priority)];
                o.raw(ARRAY, b"members", &V::array(all.iter().map(|d| V::new(DOC, d))).b);
            })
        };
        assert!(Config::parse(&of(f64::NAN, 1)).is_err() && Config::parse(&of(f64::INFINITY, 1)).is_err());
        assert_eq!(Config::stored(&of(f64::NAN, 1)).unwrap().members[1].priority, 1.0);
        let c = Config::stored(&of(f64::NAN, 0)).unwrap();
        assert!(c.members[1].priority == 0.0 && c.version < MOST_ASKED && c == c.clone());
    }
    /// Whatever version a client gives, others can follow it, and a set that an older server let go too far can still be changed.
    #[test]
    fn there_is_always_a_later_version() {
        assert_eq!(next_version(7, 3, false).unwrap(), 7);
        assert!(next_version(MOST_ASKED, 3, false).is_err() && next_version(MOST_ASKED, 3, true).is_err());
        assert!(next_version(MOST_GIVEN, 1, true).unwrap() > MOST_GIVEN + 9_999);
        assert_eq!(next_version(MOST_ASKED + 1, MOST_ASKED, false).unwrap(), MOST_ASKED + 1);
        assert_eq!(next_version(1, MOST_ASKED, true).unwrap(), MOST_ASKED + 1);
    }
    #[test]
    fn a_member_that_gets_a_vote_has_to_have_the_data_first() {
        let old = Config::parse(&doc(&[(0, "a:1", 1), (1, "b:1", 1), (2, "c:1", 0)])).unwrap();
        let mut c = Config::parse(&doc(&[(0, "a:1", 1), (1, "b:1", 1), (2, "c:1", 1)])).unwrap();
        c.welcome(&old, false, &[]);
        assert!(c.members[2].fresh && c.voters() == 2);
        c.welcome(&old, true, &[]);
        assert!(!c.members[2].fresh);
    }
    #[test]
    fn only_one_voter_may_change_at_a_time() {
        let old = Config::parse(&doc(&[(0, "a:1", 1), (1, "b:1", 1), (2, "c:1", 1)])).unwrap();
        let change = |m: &[(i32, &str, i32)]| {
            let mut c = Config::parse(&doc(m)).unwrap();
            c.version = 2;
            c.may_follow(&old, false, &[]).is_ok()
        };
        assert!(change(&[(0, "a:1", 1), (1, "b:1", 1)]));
        assert!(change(&[(0, "a:1", 1), (1, "b:1", 1), (2, "c:1", 1), (3, "d:1", 1)]));
        assert!(change(&[(0, "a:1", 1), (1, "b:1", 1), (2, "c:1", 1), (3, "d:1", 0), (4, "e:1", 0)]));
        assert!(!change(&[(0, "a:1", 1)]));
        assert!(!change(&[(0, "a:1", 1), (1, "b:1", 1), (3, "d:1", 1)]));
    }
}
