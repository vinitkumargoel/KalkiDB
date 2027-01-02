//! What is said of a collection's hidden fields goes by its name. So when its documents come to another name, an agent that may read a whole
//! database gets an entry for that one too, before they are there. Somebody can change it on the page Agents like any other.
use crate::commands::spread::Keeper;
use super::agent::{Access, Agent, Mode};
use super::changes;
use crate::base::err::*;
use crate::commands::cmd::Server;
use crate::doors::{keys::Changing, run};
use crate::types::bson::*;

/// The collections that the stages of a pipeline read, at any depth, with their databases.
pub(super) fn sources(db: &str, pipeline: &[u8], all: &mut Vec<(String, String)>) {
    for e in iter(pipeline) {
        let from = match e.key {
            b"$lookup" | b"$graphLookup" if e.t == DOC => get(e.v, b"from"),
            b"$unionWith" if e.t == DOC => get(e.v, b"coll").map(|c| El { key: b"", ..c }),
            b"$unionWith" => Some(El { key: b"", ..e }),
            _ => None,
        };
        if let Some(f) = from {
            let of = if e.key == b"$unionWith" && e.t == DOC { opt_str(e.v, "db") } else { None };
            all.extend(place(of.unwrap_or(db), &f));
        }
        if matches!(e.t, DOC | ARRAY) {
            sources(db, e.v, all);
        }
    }
}
/// A collection that is named by itself or as {db, coll}.
fn place(db: &str, e: &El) -> Option<(String, String)> {
    match e.t {
        STR => Some((db.into(), e.as_str()?.into())),
        DOC => Some((opt_str(e.v, "db").unwrap_or(db).into(), opt_str(e.v, "coll")?.into())),
        _ => None,
    }
}
/// Does this collection hold what is hidden from the agent, or is it a view that reads such a one, by itself or through others? What a view
/// makes of hidden fields nobody can tell.
pub(super) fn hidden(srv: &Server, a: &Agent, db: &str, coll: &str) -> Res<bool> {
    Ok(a.hides(db, coll) || behind(srv, a, db, coll, 0)?)
}
/// The same for what a view reads, and not for itself.
pub(super) fn behind(srv: &Server, a: &Agent, db: &str, coll: &str, deep: usize) -> Res<bool> {
    const DEEPEST: usize = 32;
    if deep > DEEPEST {
        return Ok(true);
    }
    let Some(view) = srv.db.any(&format!("{db}.{coll}"))?.and_then(|c| c.options().view.clone()) else { return Ok(false) };
    let mut all = vec![(db.to_string(), view.on)];
    sources(db, &view.pipeline, &mut all);
    for (d, c) in all {
        if a.hides(&d, &c) || behind(srv, a, &d, &c, deep + 1)? {
            return Ok(true);
        }
    }
    Ok(false)
}
/// For the commands, which know nothing of agents.
pub const KEEPER: Keeper = Keeper { copied, stored };
/// A pipeline is about to store what it read.
fn stored(srv: &Server, db: &str, coll: Option<&str>, pipeline: &[u8]) -> Res<()> {
    let Some(last) = iter(pipeline).last().and_then(|s| iter(s.v).next()) else { return Ok(()) };
    let to = match last.key {
        b"$out" => place(db, &last),
        b"$merge" if last.t == DOC => get(last.v, b"into").and_then(|i| place(db, &i)),
        b"$merge" => place(db, &last),
        _ => None,
    };
    let Some(to) = to else { return Ok(()) };
    let mut from: Vec<_> = coll.map(|c| (db.to_string(), c.to_string())).into_iter().collect();
    sources(db, pipeline, &mut from);
    copied(srv, &from, (&to.0, &to.1), false)
}
/// Documents of these collections are about to come to another one. `same`: as they are, from a single one.
fn copied(srv: &Server, from: &[(String, String)], to: (&str, &str), same: bool) -> Res<()> {
    let meant = |a: &Agent| -> Res<bool> {
        // (what is said of this very collection somebody has decided)
        if a.names(to.0, to.1) || a.sees(to.0, to.1).is_none() {
            return Ok(false);
        }
        for (db, coll) in from {
            if (&db[..], &coll[..]) != to && hidden(srv, a, db, coll)? {
                return Ok(true);
            }
        }
        Ok(false)
    };
    let all: Vec<Agent> = srv.db.catalog()?.users.iter().filter_map(Agent::of).filter(Agent::hides_any).collect();
    for a in all {
        if meant(&a)? {
            // (in a thread of its own, as this one is in the middle of a command)
            std::thread::scope(|s| s.spawn(|| note(srv, &a.key.id, from, to, same)).join()).unwrap_or_else(|_| err(INTERNAL_ERROR, "could not change what an agent may read"))?;
        }
    }
    Ok(())
}
fn note(srv: &Server, id: &str, from: &[(String, String)], to: (&str, &str), same: bool) -> Res<()> {
    let _alone = Changing::begin(id)?;
    // (in a line of its own: saving needs the catalog)
    let now = Agent::with_id(&*srv.db.catalog()?, id);
    let mut a = match now {
        Ok(a) => a,
        // it has been deleted
        Err(_) => return Ok(()),
    };
    if a.names(to.0, to.1) {
        return Ok(());
    }
    // what an $out made each day under another name is not to fill the list
    let there = |x: &Access| x.coll.as_ref().is_none_or(|c| !x.closed || srv.db.any(&format!("{}.{c}", x.db)).map_or(true, |c| c.is_some()));
    a.access.retain(there);
    let hide = match from {
        [(db, coll)] if same => a.sees(db, coll).map(|h| h.into_iter().map(str::to_string).collect::<Vec<_>>()).filter(|h| !h.is_empty()),
        _ => None,
    };
    a.access.push(Access { db: to.0.into(), coll: Some(to.1.into()), closed: hide.is_none(), hide: hide.unwrap_or_default(), acts: [Mode::Off; 5] });
    let mut sess = run::own_session(srv);
    changes::managed(srv, &a, "the server", "changed", true, || a.save(srv, &mut sess, false, None))
}
