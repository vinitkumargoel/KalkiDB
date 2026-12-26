//! $out: puts the documents into a new collection, which then takes the place of the one named.
use crate::afar;
use crate::agg::{Env, Need, Sink, Step, docs, fits};
use crate::bson::*;
use crate::cmd::ready;
use crate::err::*;
use crate::index::Def;
use crate::oplog;
use crate::options::{Options, Series};
use crate::stage::{At, choice, fields, named};
use crate::store::{Coll, Db, MAX_DOC, valid_db};
use crate::work::{self, Mem};
use std::sync::{Arc, Mutex};

const NAME: &str = "$out";
/// What the names of the collections being filled begin with, after the database.
pub const TEMP: &str = "tmp.agg_out.";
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
    far: Option<crate::afar::Temp>,
    waiting: Vec<u8>,
    n: usize,
}
/// The collection being filled. It goes when the command fails.
struct Temp {
    db: Arc<Db>,
    c: Arc<Coll>,
    _live: Live,
}
struct Live(String);
impl Drop for Live {
    fn drop(&mut self) {
        LIVE.lock().unwrap().retain(|n| *n != self.0);
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        if let Err(e) = self.db.drop_coll(&self.c.ns) {
            eprintln!("could not drop {}: {}", self.c.ns, e.msg);
        }
    }
}
/// The collections that are being filled here now.
static LIVE: Mutex<Vec<String>> = Mutex::new(vec![]);
/// Drops what an $out left behind that did not come to its end, because its server crashed or is not primary any more.
pub fn sweep(db: &Db) {
    let made = |ns: &str| ns.split_once('.').and_then(|(_, c)| c.strip_prefix(TEMP)).is_some_and(|x| matches!(x.len(), 32 | 36) && x.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'));
    let all: Vec<String> = db.catalog().map(|c| c.colls.keys().filter(|ns| made(ns)).map(|ns| ns.to_string()).collect()).unwrap_or_default();
    for ns in all {
        if !LIVE.lock().unwrap().contains(&ns)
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
    if matches!(db, "admin" | "config" | "local") {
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
            return err(73, format!("Invalid {NAME} target namespace, {db}{}{coll}", if coll.is_empty() { "" } else { "." }));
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
        if afar::on() {
            self.far = Some(crate::afar::Temp::new(&self.db, &self.coll, self.series.as_deref(), TEMP)?);
            return Ok(());
        }
        let db = &env.srv.db;
        env.run.free(&self.ns())?;
        let old = db.coll(&self.ns())?;
        if old.as_ref().is_some_and(|c| c.capped.is_some()) {
            return err(17152, format!("namespace '{}' is capped so it can't be used for {NAME}", self.ns()));
        }
        let mut options = old.as_ref().map(|c| Options::clone(&c.options())).unwrap_or_default();
        if let Some(s) = &self.series {
            match (&old, &options.series) {
                (Some(_), _) if options.view.is_some() => return err(166, format!("Namespace {} is a view, not a collection", self.ns())),
                (Some(_), None) => return err(7268700, "Cannot create a time-series collection from a non time-series collection or view."),
                (Some(_), Some(have)) => have.agrees(s, &self.ns())?,
                (None, _) => options.series = Some(Series::out(s, &self.ns())?),
            }
        }
        let first = if old.is_none() { options.series.as_ref().and_then(Series::index) } else { None };
        let mut id: [u8; 16] = random_bytes();
        id[6] = id[6] & 0x0F | 0x40;
        id[8] = id[8] & 0x3F | 0x80;
        let hex: String = id.iter().map(|b| format!("{b:02x}")).collect();
        let name = format!("{}.{TEMP}{}-{}-{}-{}-{}", self.db, &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]);
        let live = Live(name.clone());
        LIVE.lock().unwrap().push(name);
        let c = db.create(&live.0, options)?;
        env.run.changes += 1;
        self.temp = Some(Temp { db: db.clone(), c: c.clone(), _live: live });
        if let Some(d) = first {
            c.build_index(&db.log, Def::parse(&d)?, |_, _| Ok(false), &mut || Ok(()))?;
        }
        let defs: Vec<Vec<u8>> = old.iter().map(|old| Ok(old.look()?.ready().map(|i| i.def.to_doc()).collect::<Vec<_>>())).collect::<Res<Vec<_>>>()?.concat();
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
            let mut buf = vec![];
            for doc in docs(&self.waiting) {
                let doc = ready(doc, true, &mut buf)?;
                d.insert(&t.db.log, &t.c, &crate::cmd::fit(&t.c, doc, None, env.run.unchecked)?)?;
            }
        }
        env.run.changes += self.n as u64;
        if self.n > 0 {
            *env.run.stored.get_or_insert(0) += self.n as i64;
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
            return err(10334, format!("Size {} exceeds maximum {MAX_DOC}", doc.len()));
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
            t.db.rename(&t.c.ns, &to, true).map_err(|e| e.inside("Failed to rename temporary $out collection"))?;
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
