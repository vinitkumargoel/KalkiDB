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
/// `set`: the name of its own replica set.
pub(super) fn settle(db: &Db, hosts: &[String], set: Option<&str>) -> Res<Settled> {
    let mut notes = vec![];
    // the sets that this one knows of
    let mut known: Vec<String> = set.iter().map(|s| s.to_string()).collect();
    let own = crate::commands::state::one(db, IDENTITY, "shardIdentity")?;
    if let Some(d) = &own {
        let at = move_to(db, hosts, IDENTITY, d, "config")?;
        known.push(set_of(&at).into());
        let name = opt_str(d, "shardName").unwrap_or("");
        notes.push(format!("This is the shard {name}. It will look for the config servers at {at}."));
        notes.push(format!("If only this shard is restored, and to another address, the cluster goes on with the one it has until you run addShard for it, with the new address and name: \"{name}\"."));
    }
    let shards = shards(db)?;
    for d in &shards {
        let at = move_to(db, hosts, SHARDS, d, "host")?;
        known.push(set_of(&at).into());
        notes.push(format!("These config servers will look for the shard {} at {at}.", opt_str(d, "_id").unwrap_or("")));
    }
    if notes.is_empty() {
        return if hosts.is_empty() { Ok(Settled::default()) } else { err(INTERNAL_ERROR, "--hosts is for a sharded cluster, and this data is of none") };
    }
    let others: Vec<&str> = hosts.iter().map(|h| set_of(h)).filter(|s| !known.iter().any(|k| k == s)).collect();
    if !others.is_empty() {
        // the config servers know all sets, so to them it is a mistake. What is restored would go on with the address of the set that was meant
        if !shards.is_empty() {
            return err(INTERNAL_ERROR, format!("--hosts names {}, which this cluster does not have. It has {}", others.join(", "), known.join(", ")));
        }
        notes.push(format!("--hosts also names {}, which this shard does not know of. The config servers do, if that is right.", others.join(", ")));
    }
    let left: Vec<&str> = shards.iter().filter_map(|d| opt_str(d, "host")).map(set_of).filter(|s| !hosts.iter().any(|h| set_of(h) == *s)).collect();
    if !hosts.is_empty() && !left.is_empty() {
        notes.push(format!(
            "WARNING: --hosts does not say where {} is from now on, so this cluster uses it where it was. If a server of the old cluster still runs there, what is written here changes the data of that one too, and if none does, a part of the data is missing. Restore all shards",
            left.join(", ")
        ));
    }
    notes.push("If one of them has moved, restore with --hosts.".into());
    Ok(Settled { part: Some(if own.is_some() { "shard" } else { "config" }), notes })
}
/// What the config servers know of each shard.
fn shards(db: &Db) -> Res<Vec<Vec<u8>>> {
    let Some(c) = db.coll(SHARDS)? else { return Ok(vec![]) };
    let d = c.look()?;
    Ok(d.ids.all().filter_map(|r| d.doc(&db.log, r)).map(<[u8]>::to_vec).collect())
}
fn set_of(at: &str) -> &str {
    at.split('/').next().unwrap_or("")
}
/// Writes down which shards there are, if these are the config servers of a cluster: then nobody has to know it later (common.rs).
pub(super) fn shards_known(o: &mut Vec<u8>, db: &Db) {
    let all = shards(db).unwrap_or_default();
    if !all.is_empty() {
        o.raw(ARRAY, KNOWN.as_bytes(), &V::array(all.iter().map(|d| V::str(set_of(opt_str(d, "host").unwrap_or(""))))).b);
    }
}
/// The field for it: the names of their replica sets.
pub(super) const KNOWN: &str = "shards";
/// Changes the address in a document if its set is among `hosts`. Gives the one that it has then.
fn move_to(db: &Db, hosts: &[String], ns: &str, d: &[u8], key: &str) -> Res<String> {
    let at = opt_str(d, key).unwrap_or("");
    let Some(new) = hosts.iter().find(|h| set_of(h) == set_of(at)).filter(|h| *h != at) else { return Ok(at.into()) };
    let d = doc(|o| iter(d).for_each(|e| if e.key == key.as_bytes() { o.str(key, new) } else { o.el(&e) }));
    // as its primary would: nobody else has this data
    db.log.allow(Some(db.log.last().term));
    let r = crate::commands::state::keep(db, ns, opt_str(&d, "_id").unwrap_or(""), Some(&d));
    db.log.allow(None);
    r.map(|_| new.clone())
}
