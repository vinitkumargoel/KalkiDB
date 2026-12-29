//! What a restore changes in the data of a sharded cluster.
use crate::base::cluster_part::IDENTITY;
use crate::base::err::*;
use crate::storage::store::Db;
use crate::types::bson::*;

/// Tells the data of a cluster's replica set where the others are now. Gives which part of the cluster this is and
/// what there is to know about it.
pub(super) fn resettle(db: &Db, hosts: &[String]) -> Res<(Option<&'static str>, Vec<String>)> {
    const SHARDS: &str = "config.shards";
    let now = |at: &str| hosts.iter().find(|h| h.split('/').next() == at.split('/').next()).filter(|h| *h != at);
    let mut notes = vec![];
    let put = |ns: &str, d: &[u8], key: &str| -> Res<String> {
        let at = opt_str(d, key).unwrap_or("");
        let Some(new) = now(at) else { return Ok(at.into()) };
        let d = crate::types::bson::doc(|o| iter(d).for_each(|e| if e.key == key.as_bytes() { o.str(key, new) } else { o.el(&e) }));
        // as its primary would: nobody else has this data
        db.log.allow(Some(db.log.last().term));
        let r = crate::commands::state::keep(db, ns, opt_str(&d, "_id").unwrap_or(""), Some(&d));
        db.log.allow(None);
        r.map(|_| new.clone())
    };
    let own = crate::commands::state::one(db, IDENTITY, "shardIdentity")?;
    if let Some(d) = &own {
        let at = put(IDENTITY, d, "config")?;
        notes.push(format!("This is the shard {}. It will look for the config servers at {at}.", opt_str(d, "shardName").unwrap_or("")));
    }
    let mut shards = vec![];
    if let Some(c) = db.coll(SHARDS)? {
        let d = c.look()?;
        shards = d.ids.all().filter_map(|r| d.doc(&db.log, r)).map(<[u8]>::to_vec).collect();
    }
    for d in &shards {
        let at = put(SHARDS, d, "host")?;
        notes.push(format!("These config servers will look for the shard {} at {at}.", opt_str(d, "_id").unwrap_or("")));
    }
    if notes.is_empty() {
        return if hosts.is_empty() { Ok((None, notes)) } else { err(INTERNAL_ERROR, "--hosts is for a sharded cluster, and this data is of none") };
    }
    notes.push("If one of them has moved, restore with --hosts.".into());
    Ok((Some(if own.is_some() { "shard" } else { "config" }), notes))
}
