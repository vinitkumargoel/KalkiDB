//! Query settings: what an administrator has set for a shape of query.
use crate::types::show::json;
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::base::own::own;
use std::collections::BTreeMap;
use std::sync::Arc;
use super::{PARAMETERS, SETTINGS, in_use, set_use};
use super::system::keep;
use crate::engine::exec::{self, Settings as _};

// Query settings

/// What holds for all queries of one shape.
pub struct Setting {
    pub(super) hash: String,
    /// The fields of its settings document, each as it was given.
    fields: Vec<(&'static str, V<'static>)>,
    query: Option<Vec<u8>>,
    pub reject: bool,
    /// The indexes allowed for each collection.
    hints: Vec<(String, exec::Listed)>,
}
pub(super) type Settings = BTreeMap<String, Arc<Setting>>;

impl Setting {
    fn new(hash: String, fields: Vec<(&'static str, V<'static>)>, query: Option<Vec<u8>>) -> Res<Setting> {
        let (mut reject, mut hints) = (false, vec![]);
        for (k, v) in &fields {
            match *k {
                "reject" => reject = v.el().truthy(),
                "indexHints" => {
                    for h in v.el().items() {
                        let ns = opt_doc(h.v, "ns");
                        let list = get(h.v, b"allowedIndexes").iter().flat_map(|a| a.items()).map(|e| V::new(e.t, e.v)).collect();
                        hints.push((format!("{}.{}", opt_str(ns, "db").unwrap_or(""), opt_str(ns, "coll").unwrap_or("")), Arc::new(list)));
                    }
                }
                _ => {}
            }
        }
        Ok(Setting { hash, fields, query, reject, hints })
    }
    pub(super) fn read(d: &[u8]) -> Option<Setting> {
        let q = get(d, b"representativeQuery").map(|q| q.v.to_vec());
        Setting::new(opt_str(d, "queryShapeHash")?.into(), setting_fields(opt_doc(d, "settings")).ok()?, q).ok()
    }
    fn write(&self, query: bool, o: &mut Vec<u8>) {
        o.str("queryShapeHash", &self.hash);
        o.doc("settings", &self.doc());
        if let Some(q) = self.query.as_ref().filter(|_| query) {
            o.doc("representativeQuery", q);
        }
    }
}
impl exec::Settings for Setting {
    fn indexes(&self, ns: &str) -> Option<exec::Listed> {
        self.hints.iter().find(|h| h.0 == ns).map(|h| h.1.clone())
    }
    /// The settings alone, as a document.
    fn doc(&self) -> Vec<u8> {
        let mut o = vec![];
        let d = o.begin();
        self.fields.iter().for_each(|(k, v)| o.raw(v.t, k.as_bytes(), &v.b));
        o.end(d);
        o
    }
}
pub(super) fn put_settings(all: Settings) {
    set_use(SETTINGS, !all.is_empty());
    *own().state.settings.write().unwrap() = all;
}
/// Every query setting, for the stage $querySettings.
pub fn list_settings(shapes: bool, o: &mut Vec<u8>) {
    for s in own().state.settings.read().unwrap().values() {
        let d = o.begin();
        s.write(true, o);
        if let Some(q) = s.query.as_ref().filter(|_| shapes) {
            o.doc("debugQueryShape", &crate::commands::seen::shape_of(q));
        }
        o.end(d);
    }
}
/// How many there are, their size in bytes, and how many of them reject.
pub fn count_settings() -> [i64; 3] {
    let all = own().state.settings.read().unwrap();
    [all.len() as i64, all.values().map(|s| s.doc().len() as i64 + s.query.as_ref().map_or(0, |q| q.len() as i64)).sum(), all.values().filter(|s| s.reject).count() as i64]
}
/// Refuses a query that no one could run, whose shape would never come up.
fn check_query(name: &str, b: &[u8]) -> Res<()> {
    match name {
        "find" => crate::language::query::parse_filter(opt_doc(b, "filter")).map(|_| ()),
        "distinct" => crate::language::query::parse_filter(opt_doc(b, "query")).map(|_| ()),
        _ => {
            let stages = get(b, b"pipeline");
            let mut matches = stages.iter().flat_map(|p| p.items()).filter_map(|s| get(s.v, b"$match")).filter(|m| m.t == DOC);
            matches.try_for_each(|m| crate::language::query::parse_match(m.v).map(|_| ()))
        }
    }
}
/// The settings that hold for a query.
pub fn settings_for(name: &str, b: &[u8], db: &str) -> Option<Arc<Setting>> {
    if !in_use(SETTINGS) || crate::storage::store::internal_db(db) {
        return None;
    }
    own().state.settings.read().unwrap().get(&crate::commands::seen::hash_of(b, &format!("{db}.{}", get(b, name.as_bytes())?.as_str().unwrap_or("")))?).cloned()
}
/// The shape a command names by its hash or describes with a query, and that query.
fn named(cx: &Cx) -> Res<(String, Option<Vec<u8>>)> {
    let e = cx.arg;
    match e.t {
        STR => {
            let s = e.as_str().unwrap_or("");
            if s.len() % 2 > 0 || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
                return bad("Hash input is not a hex string");
            }
            if s.len() != 64 {
                return err(INVALID_LENGTH, format!("Unsupported SHA256Block hash length: {}", s.len() / 2));
            }
            Ok((s.to_uppercase(), None))
        }
        DOC => {
            let name = iter(e.v).next().map(|e| e.key).unwrap_or(b"");
            let (name, request) = match name {
                b"find" => ("find", "findCommandRequest"),
                b"aggregate" => ("aggregate", "aggregateCommandRequest"),
                b"distinct" => ("distinct", "distinctCommandRequest"),
                _ => return err(7746402, format!("QueryShape can not be computed for command: {}", json(&e))),
            };
            let Some(db) = opt_str(e.v, "$db") else { return err(IDL_FAILED_TO_PARSE, format!("BSON field '{request}.$db' is missing but a required field")) };
            crate::commands::cmd::known(crate::commands::table::named(name).expect("one of the three"), e.v)?;
            if db.is_empty() && let Some(c) = get(e.v, name.as_bytes()).filter(|c| c.t == STR) {
                return err(INVALID_NAMESPACE, format!("Invalid namespace specified: .{}", c.as_str().unwrap_or("")));
            }
            crate::language::expr::set_given(iter(opt_doc(e.v, "let")).map(|e| String::from_utf8_lossy(e.key).into_owned()).collect());
            if cx.name == "setQuerySettings" {
                if crate::storage::store::internal_db(db) {
                    return err(8584900, "setQuerySettings command cannot be used on internal databases");
                }
                let mut f = iter(opt_doc(e.v, "filter"));
                if name == "find" && f.next().is_some_and(|x| x.key == b"_id" && !crate::language::query::is_ops(&x)) && f.next().is_none() {
                    return err(7746606, "setQuerySettings command cannot be used on find queries eligible for IDHACK");
                }
            }
            check_query(name, e.v)?;
            Ok((crate::commands::seen::hash_shape(&crate::commands::seen::shape_of(e.v)), Some(e.v.to_vec())))
        }
        t => err(TYPE, format!("BSON field '{0}.{0}' is the wrong type '{1}', expected types '[string, object]'", cx.name, type_name(t))),
    }
}
/// The fields of a settings document, checked and in the order they are shown.
fn setting_fields(d: &[u8]) -> Res<Vec<(&'static str, V<'static>)>> {
    let mut o = vec![];
    for k in ["indexHints", "queryFramework", "reject", "comment"] {
        let Some(e) = get(d, k.as_bytes()) else { continue };
        let wrong = |want: &str| err(TYPE, format!("BSON field 'QuerySettings.{k}' is the wrong type '{}', expected type '{want}'", type_name(e.t)));
        let v = match k {
            "indexHints" => {
                let list = if e.t == ARRAY { V::new(ARRAY, e.v) } else { V::array([V::of(e)]) };
                for h in list.el().items() {
                    if h.t != DOC {
                        return if e.t == ARRAY {
                            err(10065, format!("invalid parameter: expected an object ({})", String::from_utf8_lossy(h.key)))
                        } else {
                            err(PARSE, "'indexHints' must be an object or an array")
                        };
                    }
                    let part = |k: &str, t: u8| match get(h.v, k.as_bytes()).filter(|e| !e.is_nullish()) {
                        None => err(IDL_FAILED_TO_PARSE, format!("BSON field 'IndexHintSpec.{k}' is missing but a required field")),
                        Some(e) if e.t != t => err(TYPE, format!("BSON field 'IndexHintSpec.{k}' is the wrong type '{}', expected type '{}'", type_name(e.t), type_name(t))),
                        Some(e) => Ok(e),
                    };
                    let ns = part("ns", DOC)?;
                    if part("allowedIndexes", ARRAY)?.items().any(|i| !matches!(i.t, STR | DOC)) {
                        return err(PARSE, "Hint must be a string or an object");
                    }
                    for (part, code) in [("db", 8727500), ("coll", 8727501)] {
                        match get(ns.v, part.as_bytes()).filter(|e| !e.is_nullish()) {
                            None => return err(code, format!("invalid index hint: 'ns.{part}' field is missing")),
                            Some(e) if e.t != STR => return err(TYPE, format!("BSON field 'IndexHintSpec.ns.{part}' is the wrong type '{}', expected type 'string'", type_name(e.t))),
                            _ => {}
                        }
                    }
                }
                // one that allows no index says nothing
                V::array(list.el().items().filter(|h| get(h.v, b"allowedIndexes").is_some_and(|a| !is_empty(a.v))).map(V::of))
            }
            "queryFramework" => match e.as_str() {
                Some("classic" | "sbe") => V::new(e.t, e.v),
                Some(x) => return bad(format!("Invalid value for 'queryFramework': expected classic or sbe, but got {x}")),
                None => return wrong("string"),
            },
            "reject" if e.t != BOOL => return wrong("bool"),
            _ => V::new(e.t, e.v),
        };
        o.push((k, v));
    }
    Ok(o)
}
fn save_settings(cx: &Cx, all: Settings) -> Res<()> {
    let mut o = vec![];
    let d = o.begin();
    o.str("_id", "querySettings");
    let a = o.begin_el(ARRAY, b"settingsArray");
    for (i, s) in all.values().enumerate() {
        let x = o.begin_el(DOC, &idx(i));
        s.write(true, &mut o);
        o.end(x);
    }
    o.end(a);
    o.end(d);
    if o.len() > 16 << 20 {
        return err(BSON_OBJECT_TOO_LARGE, "the query settings of all queries together must fit into 16 MB");
    }
    keep(&cx.srv.db, PARAMETERS, "querySettings", Some(&o).filter(|_| !all.is_empty()).map(|o| &o[..]))?;
    put_settings(all);
    Ok(())
}
/// Refuses a command that MongoDB leaves to replica sets.
pub(super) fn of_a_set(cx: &Cx, why: &str) -> Res<()> {
    if cx.srv.repl.is_some() { Ok(()) } else { err(ILLEGAL_OPERATION, format!("{} {why}", cx.name)) }
}
pub(super) fn set_settings(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("settings", "o!")])?;
    let (hash, query) = named(cx)?;
    of_a_set(cx, "can only run on replica sets or sharded clusters")?;
    let new = setting_fields(opt_doc(cx.body, "settings"))?;
    if new.is_empty() {
        return err(8727502, "settings field in setQuerySettings command cannot be empty");
    }
    let _one = own().state.change.lock().unwrap();
    let mut all = own().state.settings.read().unwrap().clone();
    let old = all.get(&hash).cloned();
    let mut fields = vec![];
    for k in ["indexHints", "queryFramework", "reject", "comment"] {
        let has = |f: &[(&str, V<'static>)]| f.iter().find(|f| f.0 == k).map(|f| f.1.clone());
        if let Some(v) = has(&new).or_else(|| old.as_ref().and_then(|s| has(&s.fields)))
            && (k != "reject" || v.el().truthy())
            && (k != "indexHints" || !is_empty(v.el().v))
        {
            fields.push((k, v));
        }
    }
    if fields.iter().all(|f| f.0 == "comment") {
        return err(7746604, "the resulting settings cannot be empty or contain only default values");
    }
    let known = old.as_ref().and_then(|s| s.query.clone());
    let fresh = known.is_none();
    let s = Arc::new(Setting::new(hash.clone(), fields, known.or(query))?);
    all.insert(hash, s.clone());
    save_settings(cx, all)?;
    s.write(fresh, o);
    Ok(())
}
pub(super) fn remove_settings(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let (hash, _) = named(cx)?;
    of_a_set(cx, "can only run on replica sets or sharded clusters")?;
    let _one = own().state.change.lock().unwrap();
    let mut all = own().state.settings.read().unwrap().clone();
    if all.remove(&hash).is_some() {
        save_settings(cx, all)?;
    }
    Ok(())
}
