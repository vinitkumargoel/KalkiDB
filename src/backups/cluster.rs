//! What a restore changes in the data of a sharded cluster: each replica set of one keeps where the others are.
use crate::base::cluster_part::IDENTITY;
use crate::base::err::*;
use crate::storage::store::Db;
use crate::types::bson::*;

const SHARDS: &str = "config.shards";

#[derive(Default)]
pub(super) struct Settled {
    /// Which part of the cluster this is: shard or config. None: it is not of a cluster.
    pub(super) part: Option<&'static str>,
    /// What there is to know about it.
    pub(super) notes: Vec<String>,
}
/// Tells the data of a cluster's replica set where the others are now, each as set/host,host.
pub(super) fn settle(db: &Db, hosts: &[String]) -> Res<Settled> {
    let mut notes = vec![];
    let own = crate::commands::state::one(db, IDENTITY, "shardIdentity")?;
    if let Some(d) = &own {
        let at = move_to(db, hosts, IDENTITY, d, "config")?;
        notes.push(format!("This is the shard {}. It will look for the config servers at {at}.", opt_str(d, "shardName").unwrap_or("")));
    }
    let mut shards = vec![];
    if let Some(c) = db.coll(SHARDS)? {
        let d = c.look()?;
        shards = d.ids.all().filter_map(|r| d.doc(&db.log, r)).map(<[u8]>::to_vec).collect();
    }
    for d in &shards {
        let at = move_to(db, hosts, SHARDS, d, "host")?;
        notes.push(format!("These config servers will look for the shard {} at {at}.", opt_str(d, "_id").unwrap_or("")));
    }
    if notes.is_empty() {
        return if hosts.is_empty() { Ok(Settled::default()) } else { err(INTERNAL_ERROR, "--hosts is for a sharded cluster, and this data is of none") };
    }
    notes.push("If one of them has moved, restore with --hosts.".into());
    Ok(Settled { part: Some(if own.is_some() { "shard" } else { "config" }), notes })
}
/// Changes the address in a document if its set is among `hosts`. Gives the one that it has then.
fn move_to(db: &Db, hosts: &[String], ns: &str, d: &[u8], key: &str) -> Res<String> {
    let at = opt_str(d, key).unwrap_or("");
    let set = |s: &str| s.split('/').next().map(str::to_string);
    let Some(new) = hosts.iter().find(|h| set(h) == set(at)).filter(|h| *h != at) else { return Ok(at.into()) };
    let d = doc(|o| iter(d).for_each(|e| if e.key == key.as_bytes() { o.str(key, new) } else { o.el(&e) }));
    // as its primary would: nobody else has this data
    db.log.allow(Some(db.log.last().term));
    let r = crate::commands::state::keep(db, ns, opt_str(&d, "_id").unwrap_or(""), Some(&d));
    db.log.allow(None);
    r.map(|_| new.clone())
}
