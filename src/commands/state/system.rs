//! Documents of the collections of the server's own.
use crate::types::bson::*;
use crate::base::err::*;
use crate::engine::exec::Run;
use crate::storage::store::Db;

/// The documents of a collection of the server's own that come out of a pipeline.
pub fn rows(srv: &crate::commands::cmd::Server, ns: &str, stages: Vec<crate::pipeline::stage::Stage>) -> Res<Vec<Vec<u8>>> {
    let (dbname, coll) = ns.split_once('.').unwrap_or((ns, ""));
    let (mut run, mut o, mut v) = (Run::default(), vec![], vec![]);
    let mut env = srv.env(&mut run, dbname);
    srv.db.carefully(|| crate::pipeline::agg::Agg::open(&mut env, Some(coll), stages, None, &mut |_, _| Ok(vec![]))?.all(&mut env, &mut o))?;
    crate::pipeline::docs::each_doc(&o, |_, d| v.push(d.to_vec()));
    Ok(v)
}
/// The document with this _id.
pub fn one(db: &Db, ns: &str, id: &str) -> Res<Option<Vec<u8>>> {
    let Some(c) = db.coll(ns)? else { return Ok(None) };
    db.carefully(|| {
        let d = c.look()?;
        Ok(d.find_id(&db.log, &V::str(id).el()).and_then(|rid| d.doc(&db.log, rid)).map(<[u8]>::to_vec))
    })
}
/// Stores the document with this _id, or takes it away.
pub fn keep(db: &Db, ns: &str, id: &str, doc: Option<&[u8]>) -> Res<()> {
    let c = match db.coll(ns)? {
        Some(c) => c,
        None if doc.is_none() => return Ok(()),
        None => db.create(ns, crate::storage::options::Options::default())?,
    };
    let mut d = c.change()?;
    let old = d.find_id(&db.log, &V::str(id).el());
    match (old, doc) {
        (Some(rid), Some(doc)) => d.replace(&db.log, &c, rid, doc),
        (Some(rid), None) => d.remove(&db.log, &c, rid),
        (None, Some(doc)) => d.insert(&db.log, &c, doc).map(|_| ()),
        (None, None) => Ok(()),
    }
}
