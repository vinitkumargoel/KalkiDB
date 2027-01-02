//! $out: puts the documents into a new collection, which then takes the place of the one named.
use crate::storage::{admit::{How, fit, ready}, index::Def, oplog, options::{Options, Series}, store::{Coll, Data, Db, TEMP, internal_db, valid_db}};
use crate::pipeline::{docs::{docs, fits}, elsewhere, env::Env, parse::{At, named}, stage::{Need, Sink, Step}};
use crate::types::bson::*;
use crate::base::{cluster_part, err::*, own::own, work::{self, Mem}};
use crate::language::args::{choice, fields};
use std::sync::Arc;

const NAME: &str = "$out";
/// Documents and bytes written each time the collection is locked.
const MANY: usize = 64;
const MUCH: usize = 1 << 20;

pub struct Out {
    db: String,
    coll: String,
    /// For a time series.
    series: Option<Vec<u8>>,
    temp: Option<Temp>,
    /// The same at a router.
    far: Option<elsewhere::Temp>,
    waiting: Vec<u8>,
    n: usize,
}
/// The collection being filled. It goes when the command fails.
struct Temp {
    db: Arc<Db>,
    c: Arc<Coll>,
    _live: Live,
    /// What the one it replaces was like, if there was one.
    old: Option<Look>,
}
/// The options and indexes of a collection.
#[derive(PartialEq)]
struct Look(Vec<u8>, Vec<Vec<u8>>);
impl Look {
    fn of(c: &Coll, d: &Data) -> Look {
        Look(c.options().to_doc(), d.ready().map(|i| i.def.to_doc()).collect())
    }
}
/// The name of a collection that is being filled, which nobody can guess. As long as this is there, `sweep` leaves it alone.
pub struct Live(pub String);
impl Live {
    pub fn new(db: &str) -> Live {
        let hex = crate::base::hash::hex(&new_uuid());
        let name = format!("{db}.{TEMP}{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]);
        own().filling.lock().unwrap().push(name.clone());
        Live(name)
    }
}
impl Drop for Live {
    fn drop(&mut self) {
        own().filling.lock().unwrap().retain(|n| *n != self.0);
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        if let Err(e) = self.db.drop_coll(&self.c.ns) {
            eprintln!("could not drop {}: {}", self.c.ns, e.msg);
        }
    }
}
/// Was this collection made for an $out to fill, `far`: by a router, which goes on when a shard has another primary, or by this server?
pub fn filled(ns: &str, far: bool) -> bool {
    let name = ns.split_once('.').and_then(|(_, c)| c.strip_prefix(TEMP));
    name.is_some_and(|x| x.len() == if far { 32 } else { 36 } && x.bytes().all(|b| b.is_ascii_hexdigit() || !far && b == b'-'))
}
/// Drops what an $out or convertToCapped left behind that did not come to its end, because its server crashed or is not primary any more.
/// Those of routers have to wait on a shard (sharding/shard/clean.rs): one may be about to take the place of another collection.
pub fn sweep(db: &Db) {
    let shard = cluster_part::part() == cluster_part::Part::Shard;
    let made = |ns: &str| filled(ns, false) || !shard && filled(ns, true);
    let all: Vec<String> = db.catalog().map(|c| c.colls.keys().filter(|ns| made(ns)).map(|ns| ns.to_string()).collect()).unwrap_or_default();
    for ns in all {
        if !own().filling.lock().unwrap().contains(&ns)
            && let Err(e) = db.drop_coll(&ns)
        {
            eprintln!("could not drop {ns}: {}", e.msg);
        }
    }
}
/// Refuses collections of the server's own.
pub fn check_target(stage: &str, codes: (i32, i32), db: &str, coll: &str) -> Res<()> {
    if coll.starts_with("system.") {
        return err(codes.0, format!("{stage} to special collection: {coll}"));
    }
    if internal_db(db) {
        return err(codes.1, format!("{stage} to internal database: {db}"));
    }
    Ok(())
}

impl Out {
    pub fn parse(e: &El, at: &At) -> Res<Out> {
        let mut series = None;
        let (db, coll) = match e.t {
            STR => (at.db, e.as_str()),
            DOC => {
                fields(NAME, e.v, &[("coll", "s!"), ("db", "s!"), ("timeseries", "o")])?;
                if let Some(t) = get(e.v, b"timeseries").filter(|t| t.t == DOC) {
                    fields("$out.timeseries", t.v, &[("timeField", "s!"), ("metaField", "s"), ("granularity", "s"), ("bucketMaxSpanSeconds", "t"), ("bucketRoundingSeconds", "t")])?;
                    if let Some(g) = opt_str(t.v, "granularity") {
                        choice("$out.timeseries.granularity", g, &["seconds", "minutes", "hours"])?;
                    }
                    for k in ["bucketMaxSpanSeconds", "bucketRoundingSeconds"] {
                        let Some(n) = get(t.v, k.as_bytes()).filter(|n| !n.is_nullish()) else { continue };
                        if !n.is_num() {
                            return err(TYPE, format!("BSON field '$out.timeseries.{k}' is the wrong type '{}', expected types '[long, double, decimal, int]'", type_name(n.t)));
                        }
                        match n.whole() {
                            s @ ..1 => return bad(format!("BSON field '{k}' value must be >= 1, actual value '{s}'")),
                            s @ 31_536_001.. => return bad(format!("BSON field '{k}' value must be <= 31536000, actual value '{s}'")),
                            _ => {}
                        }
                    }
                    series = Some(t.v.to_vec());
                }
                (opt_str(e.v, "db").unwrap_or(""), opt_str(e.v, "coll"))
            }
            t => return err(16990, format!("{NAME} only supports a string or object argument, but found {}", type_name(t))),
        };
        let coll = coll.unwrap_or("");
        if coll.is_empty() || !valid_db(db) {
            return err(INVALID_NAMESPACE, format!("Invalid {NAME} target namespace, {db}{}{coll}", if coll.is_empty() { "" } else { "." }));
        }
        named(NAME, coll, at)?;
        check_target("Can't $out", (17385, 31321), db, coll)?;
        Ok(Out { db: db.into(), coll: coll.into(), series, temp: None, far: None, waiting: vec![], n: 0 })
    }
    fn ns(&self) -> String {
        format!("{}.{}", self.db, self.coll)
    }
    /// Makes the new collection, with the indexes of the one it replaces.
    fn begin(&mut self, env: &mut Env) -> Res<()> {
        if work::movable() {
            return err(OFFLOAD, ""); // it will wait for the disk
        }
        if let Some(e) = env.writer() {
            self.far = Some(elsewhere::Temp::new(e, &self.db, &self.coll, self.series.as_deref(), TEMP)?);
            return Ok(());
        }
        let db = env.db;
        env.run.free(&self.ns())?;
        let old = db.coll(&self.ns())?;
        if old.as_ref().is_some_and(|c| c.capped.is_some()) {
            return err(17152, format!("namespace '{}' is capped so it can't be used for {NAME}", self.ns()));
        }
        let mut options = old.as_ref().map(|c| Options::clone(&c.options())).unwrap_or_default();
        if let Some(s) = &self.series {
            match (&old, &options.series) {
                (Some(_), None) => return err(7268700, "Cannot create a time-series collection from a non time-series collection or view."),
                (Some(_), Some(have)) => have.agrees(s, &self.ns())?,
                (None, _) => options.series = Some(Series::out(s, &self.ns())?),
            }
        }
        let first = if old.is_none() { options.series.as_ref().and_then(Series::index) } else { None };
        let look = old.as_ref().map(|c| c.look().map(|d| Look::of(c, &d))).transpose()?;
        let live = Live::new(&self.db);
        let c = db.create_new(&live.0, options)?;
        env.run.writes.changes += 1;
        let defs = look.as_ref().map_or(vec![], |l| l.1.clone());
        self.temp = Some(Temp { db: db.clone(), c: c.clone(), _live: live, old: look });
        if let Some(d) = first {
            c.build_index(&db.log, Def::parse(&d)?, |_, _| Ok(false), &mut || Ok(()))?;
        }
        for d in &defs {
            c.build_index(&db.log, Def::parse(d)?, |_, _| Ok(false), &mut || Ok(()))?;
        }
        if db.log.replicated() && !defs.is_empty() {
            defs.iter().for_each(|d| oplog::indexed(&c, d));
            db.save(&db.change_catalog())?;
        }
        Ok(())
    }
    fn write(&mut self, env: &mut Env) -> Res<()> {
        work::intact()?;
        if let Some(t) = &mut self.far {
            if self.n > 0 {
                t.add(docs(&self.waiting))?;
            }
            self.waiting.clear();
            self.n = 0;
            return Ok(());
        }
        let Some(t) = &self.temp else { return Ok(()) };
        {
            let mut d = t.c.change()?;
            let (how, mut buf) = (How { any_id: t.c.series, ..How::USUAL }, vec![]);
            for doc in docs(&self.waiting) {
                let doc = ready(doc, how, &mut buf)?;
                d.insert(&t.db.log, &t.c, &fit(&t.c, doc, None, env.run.writes.unchecked)?)?;
            }
        }
        env.run.writes.changes += self.n as u64;
        if self.n > 0 {
            *env.run.writes.stored.get_or_insert(0) += self.n as i64;
        }
        self.waiting.clear();
        self.n = 0;
        env.run.tick(0)
    }
}
impl Step for Out {
    fn copy(&self) -> Box<dyn Step> {
        Box::new(Out { db: self.db.clone(), coll: self.coll.clone(), series: self.series.clone(), temp: None, far: None, waiting: vec![], n: 0 })
    }
    fn each(&mut self, doc: &[u8], mem: &mut Mem, _: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
        let Some(env) = env else { return Ok(true) };
        if self.temp.is_none() && self.far.is_none() {
            self.begin(env)?;
        }
        fits(doc)?;
        if doc.len() > MAX_DOC {
            return err(BSON_OBJECT_TOO_LARGE, format!("Size {} exceeds maximum {MAX_DOC}", doc.len()));
        }
        self.waiting.extend_from_slice(doc);
        self.n += 1;
        let many = if self.far.is_some() { 1000 } else { MANY };
        if self.n >= many || self.waiting.len() >= MUCH {
            mem.set(self.waiting.capacity())?;
            self.write(env)?;
        }
        Ok(true)
    }
    fn end(&mut self, _: &mut Mem, _: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        let Some(env) = env else { return Ok(()) };
        if self.temp.is_none() && self.far.is_none() {
            self.begin(env)?;
        }
        self.write(env)?;
        if let Some(t) = self.far.take() {
            return t.done(&self.coll).map_err(|e| e.inside("Failed to rename temporary $out collection"));
        }
        let to = self.ns();
        env.run.free(&to)?;
        if let Some(t) = &self.temp {
            // whoever changed the collection meanwhile was told that it is done
            let same = |_: &Coll, now: Option<(&Coll, &Data)>| {
                let now = now.map(|(c, d)| Look::of(c, d));
                if now == t.old { Ok(()) } else { elsewhere::changed(&to) }
            };
            t.db.rename_when(&t.c.ns, &to, true, &same).map_err(|e| e.inside("Failed to rename temporary $out collection"))?;
        }
        self.temp = None; // there is nothing under its name any more
        Ok(())
    }
    fn aside(&self) -> bool {
        true
    }
    fn stores(&self) -> bool {
        true
    }
    fn needs(&self, _: &At, out: &mut Vec<Need>) {
        out.extend(["insert", "remove"].map(|a| (self.db.clone(), self.coll.clone(), a)));
    }
}
