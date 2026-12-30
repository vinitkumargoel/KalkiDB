//! How a query would run.
use super::pipelines::{bounded, guard, prepared};
use super::{Call, array, json, quoted_data};
use crate::base::err::*;
use crate::types::bson::*;

/// The reply to explain. `run`: with numbers from running it.
pub(super) fn explained(c: &mut Call, db: &str, coll: &str, stages: &[Vec<u8>], run: bool) -> Res<Vec<u8>> {
    let inner = doc(|o| {
        o.str("aggregate", coll);
        o.raw(ARRAY, b"pipeline", &array(stages));
        o.doc("cursor", EMPTY);
    });
    c.command(db, |o| {
        o.doc("explain", &inner);
        o.str("verbosity", if run { "executionStats" } else { "queryPlanner" });
    })
}
/// What an explain says, without what an agent has no use for.
pub(super) struct Plan {
    pub ns: String,
    /// It goes through all of the collection.
    pub scan: bool,
    steps: Vec<Vec<u8>>,
    later: Vec<Vec<u8>>,
    totals: Vec<u8>,
}
impl Plan {
    pub fn of(r: &[u8]) -> Plan {
        let stages: Vec<El> = get(r, b"stages").iter().flat_map(|s| s.items()).collect();
        let first = stages.first().and_then(|s| get(s.v, b"$cursor")).map_or(r, |c| c.v);
        let (plan, stats) = (opt_doc(first, "queryPlanner"), opt_doc(first, "executionStats"));
        let mut p = Plan { ns: opt_str(plan, "namespace").unwrap_or("").into(), scan: false, steps: vec![], later: vec![], totals: vec![] };
        let tree = get(stats, b"executionStages").or(get(plan, b"winningPlan"));
        if let Some(t) = tree.filter(|t| t.t == DOC) {
            p.walk(t.v);
        }
        p.totals = doc(|o| {
            for (from, to) in [("nReturned", "returned"), ("totalDocsExamined", "docsExamined"), ("totalKeysExamined", "keysExamined"), ("executionTimeMillis", "millis")] {
                if let Some(e) = get(stats, from.as_bytes()) {
                    o.raw(e.t, to.as_bytes(), e.v);
                }
            }
        });
        for s in stages.iter().filter(|s| get(s.v, b"$cursor").is_none()) {
            p.later.push(doc(|o| {
                for (i, e) in iter(s.v).enumerate() {
                    match e.key {
                        _ if i == 0 => o.str("stage", &e.text_key()),
                        b"nReturned" | b"totalDocsExamined" | b"totalKeysExamined" | b"collectionScans" | b"indexesUsed" | b"executionTimeMillisEstimate" => o.el(&e),
                        _ => {}
                    }
                }
            }));
        }
        p
    }
    fn walk(&mut self, d: &[u8]) {
        self.scan |= opt_str(d, "stage") == Some("COLLSCAN");
        self.steps.push(doc(|o| {
            for e in iter(d).filter(|e| matches!(e.key, b"stage" | b"indexName" | b"keyPattern" | b"direction" | b"nReturned" | b"docsExamined" | b"keysExamined" | b"limitAmount" | b"sortPattern" | b"usedDisk")) {
                o.el(&e);
            }
        }));
        for e in iter(d) {
            match e.key {
                b"inputStage" | b"outerStage" | b"innerStage" | b"thenStage" | b"elseStage" if e.t == DOC => self.walk(e.v),
                b"inputStages" if e.t == ARRAY => e.items().filter(|x| x.t == DOC).for_each(|x| self.walk(x.v)),
                _ => {}
            }
        }
    }
}
pub(super) fn explain(c: &mut Call) -> Res<String> {
    let most = c.agent.docs() + 1;
    let (db, coll, stages) = prepared(c, most)?;
    let run = c.arg("run").is_some_and(|e| e.truthy());
    if run {
        guard(c, &db, &coll, &stages)?;
    }
    let mut p = Plan::of(&explained(c, &db, &coll, &stages, run)?);
    if p.ns != format!("{db}.{coll}") {
        // what a view reads is not the agent's to know
        p.steps = p.steps.iter().map(|s| doc(|o| iter(s).filter(|e| !matches!(e.key, b"indexName" | b"keyPattern" | b"sortPattern")).for_each(|e| o.el(&e)))).collect();
    }
    let o = doc(|o| {
        o.bool("readsWholeCollection", p.scan && !bounded(&stages));
        if run {
            o.doc("measured", &p.totals);
        }
        let list = |all: Vec<Vec<u8>>| V::array(all.into_iter().map(|d| V::own(DOC, d))).b.into_owned();
        o.raw(ARRAY, b"plan", &list(p.steps));
        if !p.later.is_empty() {
            o.raw(ARRAY, b"laterStages", &list(p.later));
        }
    });
    let what = if run { "The plan of this query, and what it took" } else { "The plan of this query, which was not run" };
    Ok(quoted_data(&format!("{what}. Each step gets its documents from the one below it."), &json(&o)?, ""))
}
