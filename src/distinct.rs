//! distinct answered by an index: of all the keys that begin with the same value only the first is looked at.
use crate::bson::*;
use crate::err::*;
use crate::exec::{KILLED, Run};
use crate::index::{Index, MAX_KEY, certain};
use crate::plan::{self, Access, Plan, Range};
use crate::query::M;
use crate::spec::Kind;
use crate::store::{Coll, Data, Db};

pub struct Leap {
    name: String,
    /// The number of that index: another may get its name.
    born: u64,
    ranges: Vec<Range>,
    /// Which of the index's fields is asked for.
    n: usize,
    /// The ranges hold nothing else than what is looked for.
    exact: bool,
}

/// Can the values be read this way? What `plan` says about the filter still holds then.
pub fn leap(c: &Coll, plan: &Plan, filter: &M, key: &str, run: &mut Run) -> Res<Option<(Leap, Plan)>> {
    if run.view.is_some() || key == "_id" {
        return Ok(None);
    }
    let fits = |i: &Index| matches!(i.def.kind, Kind::Plain) && i.def.rule.is_none() && !i.tangled && i.done();
    let numbered = |i: &Index| i.def.key.iter().any(|(p, _)| p.s.split('.').any(|s| s.bytes().all(|b| b.is_ascii_digit())));
    let place = |i: &Index| i.def.key.iter().position(|(p, _)| p.s == key);
    let d = c.look()?;
    let whole = matches!(filter, M::True);
    let (i, ranges) = match &plan.access {
        Access::Scan { .. } if whole && run.settings.is_none() && !run.filtered && d.clustered.is_none() => {
            let good = |i: &&Index| fits(i) && !numbered(i) && !i.def.hidden && i.def.partial.is_none() && place(i) == Some(0);
            match d.idx.iter().filter(good).min_by_key(|i| i.def.key.len()) {
                Some(i) => (i, vec![(vec![], vec![255; 8])]),
                None => return Ok(None),
            }
        }
        Access::Index { name, ranges, skip: 0, back: false, .. } => match d.idx.iter().find(|i| i.def.name == *name) {
            Some(i) if fits(i) && !numbered(i) && (!i.multikey || whole && place(i) == Some(0)) => (i, ranges.clone()),
            _ => return Ok(None),
        },
        _ => return Ok(None),
    };
    let Some(n) = place(i) else { return Ok(None) };
    let shown = plan::shown(i, filter, &i.def.key_doc, 0, &[]);
    let all = filter.conjuncts();
    if whole && n > 0 || !all.iter().all(|m| shown.sure(m)) {
        return Ok(None);
    }
    let first = |m: &M| matches!(m, M::Path(p, _) if p.s == i.def.key[0].0.s);
    let l = Leap { name: i.def.name.clone(), born: i.born, ranges: ranges.clone(), n, exact: whole || !i.cut && all.iter().all(first) };
    let access = Access::Index { name: l.name.clone(), ranges, skip: 0, back: false, dedup: false, covered: true, on_key: None, seek: None, key_doc: i.def.key_doc.clone() };
    run.plan = access.summary().replacen("IXSCAN", "DISTINCT_SCAN", 1);
    let p = Plan { access, sorted: true, near: None, rivals: false, lead: None, other: None, trimmed: false };
    run.plan_detail = Some(p.clone());
    if matches!(plan.access, Access::Scan { .. }) {
        run.scans = run.scans.saturating_sub(1);
        i.uses.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    Ok(Some((l, p)))
}

impl Leap {
    /// How much of `key` belongs to the fields up to the one asked for, whose value goes to `o`.
    /// `doc` gives the document when the key alone does not tell.
    fn read<'a>(&self, i: &Index, key: &[u8], o: &mut Vec<u8>, doc: &mut dyn FnMut() -> &'a [u8]) -> Option<usize> {
        let from_key = |o: &mut Vec<u8>| {
            let (mut at, key) = (0, certain(key));
            for (n, (_, desc)) in i.def.key.iter().enumerate().take(self.n + 1) {
                let num = i.readable(n, true).map(|r| r.0);
                o.clear();
                at += decode(&key[at..], *desc, if n == self.n { num? } else { num.unwrap_or(DOUBLE) }, b"", o)?;
            }
            Some(at)
        };
        if let Some(at) = from_key(o) {
            return Some(at);
        }
        let vals = i.def.values_of(doc(), key)?;
        let mut part = vec![];
        for (e, (_, desc)) in iter(&vals).zip(&i.def.key).take(self.n + 1) {
            encode_dir(&e, *desc, &mut part);
            o.clear();
            o.raw(e.t, b"", e.v);
        }
        if certain(key).starts_with(&part) {
            return Some(part.len());
        }
        // cut within the value: that of all with this very key
        (key.len() == MAX_KEY).then_some(key.len())
    }
    /// Gives each value at least once, until `f` says stop.
    pub fn walk(&self, db: &Db, c: &Coll, m: &M, run: &mut Run, f: &mut dyn FnMut(&El) -> Res<bool>) -> Res<()> {
        let mut r = 0;
        let mut at = self.ranges.first().map_or(vec![], |r| r.0.clone());
        while r < self.ranges.len() {
            let looked = run.keys + run.docs;
            {
                let d = c.look()?;
                if !self.some(db, &d, m, run, (&mut r, &mut at), f)? {
                    return Ok(());
                }
            }
            run.tick((run.keys + run.docs - looked) as i64)?;
        }
        Ok(())
    }
    fn some(&self, db: &Db, d: &Data, m: &M, run: &mut Run, (r, at): (&mut usize, &mut Vec<u8>), f: &mut dyn FnMut(&El) -> Res<bool>) -> Res<bool> {
        let Some(i) = d.ready().find(|i| i.born == self.born) else { return err(KILLED, format!("query plan killed :: index '{}' dropped", self.name)) };
        let t = &i.tree;
        let (mut key, mut next, mut val) = (vec![], vec![], vec![]);
        let mut p = t.seek(at);
        let mut more = t.read(p, &mut key);
        for _ in 0..512 {
            if !more || key >= self.ranges[*r].1 {
                *r += 1;
                let Some((lo, _)) = self.ranges.get(*r) else { return Ok(true) };
                if more && key >= *lo {
                    continue;
                }
                p = t.seek(lo);
                more = t.read(p, &mut key);
                continue;
            }
            run.keys += 1;
            let rid = key.len() - 4;
            let mut doc = None;
            let id = u32::from_be_bytes(key[rid..].try_into().unwrap());
            let mut docs = 0;
            let mut fetch = || {
                *doc.get_or_insert_with(|| {
                    docs = 1;
                    d.doc(&db.log, id).unwrap()
                })
            };
            let met = self.exact || m.matches(fetch());
            let same = if met { Some(self.read(i, &key[..rid], &mut val, &mut fetch).map_or_else(|| err(KILLED, "query plan killed :: a key that its document does not have"), Ok)?) } else { None };
            run.docs += docs;
            if same.is_some() {
                let e = El { t: val[0], key: b"", v: &val[2..] };
                // an array inside of an array counts as its items
                let items = if e.t == ARRAY { iter(e.v).collect() } else { vec![e] };
                for e in &items {
                    if !f(e)? {
                        return Ok(false);
                    }
                }
            }
            p = t.next(p);
            more = t.read(p, &mut next);
            if let Some(n) = same.filter(|n| more && next.starts_with(&key[..*n])) {
                key.truncate(n);
                p = t.seek(&plan::after(&key));
                more = t.read(p, &mut next);
            }
            std::mem::swap(&mut key, &mut next);
        }
        if more {
            *at = key;
        } else {
            *r = self.ranges.len();
        }
        Ok(true)
    }
}
