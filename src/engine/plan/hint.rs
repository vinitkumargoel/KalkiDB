//! The indexes that a query may use: the one its hint names, or those that an administrator allows.
use crate::base::err::*;
use crate::engine::plan::choose::Task;
use crate::storage::index::Index;
use crate::storage::spec;
use crate::storage::store::id_key;
use crate::types::bson::*;

/// What a hint asks for.
pub(super) enum Hint {
    Index(String),
    Scan { back: bool },
}
/// Do the indexes an administrator allows include this one?
fn allows(list: &[V], name: &str, key: &[u8]) -> bool {
    list.iter().any(|v| v.el().as_str() == Some(name) || v.t == DOC && v.el().same(&El { t: DOC, key: b"", v: key }))
}
impl Task<'_> {
    /// Does the administrator leave this index to the query?
    pub(super) fn allowed(&self, name: &str, key: &[u8]) -> bool {
        self.w.only.is_none_or(|o| allows(o, name, key))
    }
    /// May the query use this index?
    pub(super) fn may_use(&self, i: &Index) -> bool {
        self.hinted.as_ref().map_or(!i.def.hidden, |h| *h == i.def.name) && self.allowed(&i.def.name, &i.def.key_doc)
    }
    /// Finds what the hint `h` names. `natural`: the direction of a sort on $natural.
    pub(super) fn find_hint(&self, h: &El, natural: Option<bool>) -> Res<Hint> {
        let (d, w) = (self.d, self.w);
        if w.bounds.is_some() && h.t == DOC && get(h.v, b"$natural").is_some() {
            return err(NO_QUERY_EXECUTION_PLANS, "error enumerating plans for query: planner returned error :: caused by :: min and max are incompatible with $natural");
        }
        // Every way to name an index goes through these two, so that none finds one that another would not.
        let known = |i: &Index| !i.def.hidden && w.at.is_none_or(|at| i.made < at);
        // (in MongoDB the key of a partial TTL index on a time series is not that of its buckets)
        let named = |i: &&Index| known(i) && !(d.loose && i.def.ttl.is_some() && i.def.partial.is_some()) && El { t: DOC, key: b"", v: &i.def.key_doc }.same(h);
        if h.t == DOC
            && let (Some(a), Some(b)) = (d.ready().find(named), d.ready().filter(named).nth(1))
        {
            let show = |i: &Index| format!("kp: {}{} name: '({}, )' io: {}", spec::shown(&i.def.key_doc), if i.def.sparse { " sparse" } else { "" }, i.def.name, spec::shown(&i.def.to_doc()));
            return err(INDEX_NOT_FOUND, format!("error enumerating plans for query: planner returned error :: caused by :: Hint matched multiple indexes, must hint by index name. Matched: {} and {}", show(a), show(b)));
        }
        let found = match (h.t, h.as_str()) {
            (DOC, _) if get(h.v, b"$natural").is_some() => return Ok(Hint::Scan { back: natural.unwrap_or(opt_int(h.v, "$natural", 1) < 0) }),
            (DOC, _) if !d.loose && El::same(h, &El { t: DOC, key: b"", v: &id_key() }) => "_id_".to_string(),
            (_, Some(s)) if d.clustered.is_some() => (if d.clustered.as_deref() == Some(s) {
                "_id_"
            } else if d.ready().any(|i| i.def.name == s && known(i)) {
                s
            } else {
                ""
            })
            .to_string(),
            (DOC, _) => d.ready().find(named).map_or(String::new(), |i| i.def.name.clone()),
            (_, Some(s)) if s == "_id_" && !d.loose || d.ready().any(|i| i.def.name == s && known(i)) => s.to_string(),
            _ => String::new(),
        };
        if found.is_empty() {
            return bad("error enumerating plans for query: planner returned error :: caused by :: hint provided does not correspond to an existing index");
        }
        Ok(Hint::Index(found))
    }
}
