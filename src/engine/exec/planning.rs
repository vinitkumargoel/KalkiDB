//! From a query to its plan: what administrators allow, what is noted of the plan, and planning anew.
use crate::base::err::*;
use crate::engine::exec::find::check_live;
use crate::engine::exec::query::Query;
use crate::engine::exec::rules::{allowed, rules};
use crate::engine::exec::run::Run;
use crate::engine::plan::{self, Access, Choice, Plan, Want};
use crate::engine::search;
use crate::language::meta;
use crate::language::query::{M, Path};
use crate::storage::store::{Coll, Data, Db, internal_db};
use crate::types::bson::*;
use std::sync::atomic::Ordering::*;

/// Is this a collection of the server itself, which notablescan leaves alone?
fn ours(ns: &str) -> bool {
    ns.split('.').next().is_some_and(internal_db)
}
/// Does the filter ask for something of _id, which always has an index?
pub(super) fn by_id(m: &M) -> bool {
    match m {
        M::Path(p, _) => p.s == "_id",
        M::And(v) => v.iter().any(by_id),
        _ => false,
    }
}
/// Notes for $indexStats which indexes a plan reads.
pub(super) fn used(d: &Data, a: &Access) {
    match a {
        Access::Index { name, .. } => {
            if let Some(i) = d.index(name) {
                i.uses.fetch_add(1, Relaxed);
            }
        }
        Access::Text(s) => {
            if let Some(i) = d.idx.iter().find(|i| i.def.name == s.name) {
                i.uses.fetch_add(1, Relaxed);
            }
        }
        Access::Or(v) => v.iter().for_each(|a| used(d, a)),
        Access::Ids(_) => {
            if let Some(i) = &d.by_id {
                i.uses.fetch_add(1, Relaxed);
            }
        }
        _ => {}
    }
}
pub(super) fn make_plan(db: &Db, c: &Coll, q: &Query, run: &mut Run) -> Res<Plan> {
    let mut only = allowed(c, q, run);
    loop {
        let d = c.look()?;
        let hint = q.hint.as_ref().and_then(|h| get(h, b""));
        let w = Want { filter: &q.filter, sort: &q.sort, limit: if q.limit > 0 { q.limit.saturating_add(q.skip) } else { 0 }, hint: hint.as_ref(), fields: q.fields.as_deref(), only: only.as_ref().map(|o| &o.indexes[..]), nulls: q.nulls, bounds: q.bounds.as_deref(), scored: q.asks & meta::TEXT != 0, skips: true, must: false, leads: run.view.is_none() && !q.keys && q.asks == 0, at: run.view.as_ref().map(|v| v.snap.ts) };
        match plan::choose(&d, &w)? {
            // settings that no plan can follow are passed over
            Choice::Ready(p) if matches!(p.access, Access::Scan { .. }) && only.as_ref().is_some_and(|o| o.or_any && !o.indexes.iter().any(|v| get(&v.b, b"$natural").is_some())) => only = None,
            Choice::Ready(p) => {
                if plan::NO_SCAN.load(Relaxed) && matches!(p.access, Access::Scan { .. }) && !matches!(&q.filter, M::True) && !by_id(&q.filter) && !ours(&c.ns) {
                    let why = if hint.is_some() { "could not force a collection scan :: caused by :: not allowed to output a collection scan because 'notablescan' is enabled" } else { "No indexed plans available, and running with 'notablescan' 2" };
                    return err(NO_QUERY_EXECUTION_PLANS, format!("error processing query: ns={} planner returned error :: caused by :: {why}", c.ns));
                }
                run.count.scans += matches!(p.access, Access::Scan { .. }) as u64;
                run.saw(&p);
                if p.rivals && run.planned.new.is_none() {
                    run.planned.new = rules().and_then(|r| r.first_of_kind(c, q));
                }
                if p.other.is_none() && !run.planned.trying {
                    used(&d, &p.access);
                }
                return Ok(p);
            }
            Choice::NeedById => {
                drop(d);
                run.heavy()?;
                c.need_by_id(&db.log, &mut || run.tick(0))?;
            }
        }
    }
}
/// Would an index give what this query finds in that order?
pub fn in_order(c: &Coll, q: &Query, by: &[(Path, bool)], run: &mut Run) -> Res<bool> {
    let only = allowed(c, q, run);
    let hint = q.hint.as_ref().and_then(|h| get(h, b""));
    let w = Want { filter: &q.filter, sort: by, limit: 0, hint: hint.as_ref(), fields: None, only: only.as_ref().map(|o| &o.indexes[..]), nulls: q.nulls, bounds: None, scored: q.asks & meta::TEXT != 0, skips: false, must: false, leads: false, at: run.view.as_ref().map(|v| v.snap.ts) };
    Ok(match plan::choose(&*c.look()?, &w)? {
        Choice::Ready(p) => p.sorted,
        Choice::NeedById => by[0].0.s == "_id",
    })
}
/// Reads a $text for the text index the collection has.
pub(super) fn aim(c: &Coll, m: &mut M) -> Res<()> {
    if m.has_text() { search::aim(&*c.look()?, m) } else { Ok(()) }
}
/// After a plan has lost its index a write makes another one, unless the collection itself is gone.
pub(super) fn plan_again(c: &Coll, run: &Run, e: Err) -> Res<()> {
    match c.is_dropped() {
        true if run.view.is_none() => check_live(c),
        true => Err(e),
        false => Ok(()),
    }
}
