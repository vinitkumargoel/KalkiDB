//! The router of a sharded cluster (--configdb): it keeps no data. Each command goes to the shards that have what it is about,
//! and their answers become one.
use crate::base::cluster_part::{self, Part};
use crate::base::err::*;
use crate::commands::cmd::Cx;
use crate::commands::table::{AtRouter, Command, Handler, Need, ROUTER, row};
use crate::sharding::permit;
use crate::sharding::{across, mesh};
use crate::types::bson::*;
use std::time::Duration;

mod catalog;
mod merge;
mod modify;
mod pipeline;
mod read;
mod rehome;
mod search;
mod send;
mod session;
mod write;
pub use merge::Merge;
#[cfg(not(feature = "embed"))]
pub use merge::chores;
pub use send::{again, at_first, command, know_shards, pass_on, send_all, sharded};
pub use session::{moment, options, options_of, resume};
pub use catalog::{everywhere, spread};
pub use pipeline::other;
pub use super::permit::fresh;
pub use write::{Act, write};
use send::R;
use session::keep_options;

const LONG: Duration = Duration::from_secs(24 * 3600);

pub fn on() -> bool {
    cluster_part::part() == Part::Router
}
/// Answers a client's command. A shard whose primary has changed, or that ends, says so with codes that drivers would take for the
/// router's own: they would drop all connections to it. So the router says that it can't reach the shard.
pub fn answer(cx: &mut Cx, local: Handler, o: &mut Vec<u8>, from: usize) -> Res<()> {
    let r = run(cx, local, o);
    if crate::base::stop::stopped() {
        return r; // that is the router itself
    }
    let text = |m: &str| m.replace("not primary", "(NOT_PRIMARY)").replace("not master", "(NOT_PRIMARY)").replace("node is recovering", "(NODE_IS_RECOVERING)");
    match r {
        Err(e) if mesh::deposed(e.code) => Err(Err { code: HOST_UNREACHABLE, msg: text(&e.msg), extra: e.extra }),
        Ok(()) => {
            let known = |k: &[u8]| matches!(k, b"writeErrors" | b"writeConcernError");
            let away = |d: &[u8]| mesh::deposed(opt_int(d, "code", 0) as i32);
            let met = |e: &El| known(e.key) && if e.t == ARRAY { e.items().any(|x| away(x.v)) } else { away(e.v) };
            if elements(&o[from..]).any(|e| met(&e)) {
                let one = |d: &[u8]| {
                    if !away(d) {
                        return d.to_vec();
                    }
                    doc(|o| {
                        for e in iter(d) {
                            match e.key {
                                b"code" => o.i32("code", HOST_UNREACHABLE),
                                b"codeName" => o.str("codeName", &code_text(HOST_UNREACHABLE)),
                                b"errmsg" => o.str("errmsg", &text(&e.text())),
                                _ => o.el(&e),
                            }
                        }
                    })
                };
                let was = o.split_off(from);
                for e in elements(&was) {
                    match e.t {
                        _ if !known(e.key) => o.el(&e),
                        ARRAY => o.raw(ARRAY, e.key, &V::array(e.items().map(|x| V::own(DOC, one(x.v)))).b),
                        _ => o.raw(e.t, e.key, &one(e.v)),
                    }
                }
            }
            Ok(())
        }
        r => r,
    }
}
/// Runs a command that came to a router.
pub fn run(cx: &mut Cx, local: Handler, o: &mut Vec<u8>) -> Res<()> {
    if get(cx.body, b"autocommit").is_some() {
        cx.run.heavy()?;
    }
    permit::check(cx)?;
    cx.hears()?;
    // a statement that is refused as soon as its transaction is found has ended it, like one that fails later
    let r = across::enter(cx).and_then(|_| if cx.command.ends_txn() { across::end(cx, cx.srv.cluster(), o) } else { go(cx, local, o) });
    if r.is_ok() && get(cx.body, b"autocommit").is_some() {
        across::put_token(o);
    }
    if matches!(&r, Err(e) if e.code == MIGRATION_CONFLICT) {
        // the next try has nothing open yet, so it may wait for the new place, which it does when it has to ask
        cx.named_ns().iter().for_each(|n| cx.srv.cluster().forget(n));
        cx.arg.as_str().iter().for_each(|c| cx.srv.cluster().forget(&format!("{}.{c}", cx.db)));
    }
    across::leave(cx, matches!(&r, Err(e) if !matches!(e.code, OFFLOAD | LATER)) || cx.write.failed);
    r
}
fn go(cx: &mut Cx, local: Handler, o: &mut Vec<u8>) -> Res<()> {
    session::during(|| carry_out(cx, local, o))
}
fn carry_out(cx: &mut Cx, local: Handler, o: &mut Vec<u8>) -> Res<()> {
    if cx.name == "getMore" || cx.name == "bulkWrite" {
        cx.run.heavy()?;
        if cx.name == "bulkWrite" {
            keep_options(cx); // a getMore has its cursor's
        }
        return local(cx, o);
    }
    if cx.command.at_router == AtRouter::Runs {
        return local(cx, o);
    }
    cx.run.heavy()?;
    keep_options(cx);
    let start = o.len();
    let mut tries = 0;
    loop {
        match far_off(cx, local, o) {
            // the time was chosen here, so any newer one will do as well
            Err(e) if matches!(e.code, crate::base::err::SNAPSHOT_TOO_OLD | SNAPSHOT_UNAVAILABLE) && tries < 20 && moment().is_some() && get(opt_doc(cx.body, "readConcern"), b"atClusterTime").is_none() => {
                crate::base::waits::pause(Duration::from_millis(tries));
                tries += 1;
                o.truncate(start);
                keep_options(cx);
            }
            r => return r,
        }
    }
}
fn far_off(cx: &mut Cx, local: Handler, o: &mut Vec<u8>) -> Res<()> {
    let command = cx.command;
    let mut r = R { m: cx.srv.cluster(), cx };
    match command.at_router {
        AtRouter::Runs => local(r.cx, o),
        AtRouter::AsksShards => at_shards(command.name).expect("a test sees to that")(&mut r, local, o),
        AtRouter::AsksConfig => r.ask_config(o),
        AtRouter::Refuses => refuse(command.name),
    }
}
/// How the shards carry out a command, for each that the table of commands leaves to them.
fn at_shards(name: &str) -> Option<fn(&mut R, Handler, &mut Vec<u8>) -> Res<()>> {
    Some(match name {
        "find" => |r, local, o| r.find(local, o),
        "count" => |r, _, o| r.count(o),
        "distinct" => |r, _, o| r.distinct(o),
        "aggregate" => |r, local, o| r.aggregate(local, o),
        // the shards give the documents, and the scripts run here
        "mapReduce" => |r, local, o| local(r.cx, o),
        "insert" | "update" | "delete" => |r, _, o| r.write_command(o),
        "findAndModify" => |r, _, o| r.modify(o),
        "create" => |r, _, o| r.create(o),
        "drop" => |r, _, o| r.drop(o),
        "dropDatabase" => |r, _, _| r.drop_database(),
        "createIndexes" => |r, _, o| r.create_indexes(o),
        "dropIndexes" => |r, _, o| r.drop_indexes(o),
        "collMod" => |r, _, o| r.coll_mod(o),
        "dataSize" => |r, _, o| r.data_size(o),
        "listIndexes" | "planCacheListFilters" | "convertToCapped" | "cloneCollectionAsCapped" => |r, _, o| r.at_seat(o),
        "validate" => |r, _, o| r.validate(o),
        "collStats" => |r, _, o| r.coll_stats(o),
        "dbStats" => |r, _, o| r.db_stats(o),
        "listCollections" => |r, _, o| r.list_collections(o),
        "listDatabases" => |r, _, o| r.list_databases(o),
        "renameCollection" => |r, _, _| r.rename(),
        "explain" => |r, _, o| r.explain(o),
        _ => return None,
    })
}
/// The answer to a command that a router cannot carry out.
fn refuse(name: &str) -> Res<()> {
    match name {
        "replSetGetStatus" => err(0, "replSetGetStatus is not supported through mongos"),
        "replSetGetConfig" | "replSetInitiate" | "replSetReconfig" | "replSetStepDown" | "applyOps" | "top" | "profile" | "fsync" | "fsyncUnlock" | "createBackup" | "compact" | "reIndex" => {
            err(COMMAND_NOT_SUPPORTED, format!("{name} is not supported through a router: send it to the shard"))
        }
        _ => err(COMMAND_NOT_FOUND, format!("no such cmd: {name}")),
    }
}
/// The commands that only a router has.
pub const COMMANDS: &[Command] = &[
    row("isdbgrid", is_router, Need::None).pooled().options(&[]).only_at(ROUTER).router(AtRouter::Runs),
    row("netstat", netstat, Need::None).pooled().options(&[]).only_at(ROUTER).router(AtRouter::Runs),
    row("flushRouterConfig", forget_routes, Need::Cluster("flushRouterConfig")).pooled().options(&[]).only_at(ROUTER).router(AtRouter::Runs),
    row("getShardVersion", shard_version, Need::Cluster("getShardVersion")).pooled().only_at(ROUTER).router(AtRouter::Runs),
];
fn is_router(_: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    o.i32("isdbgrid", 1);
    o.str("hostname", &crate::base::sys::host_name());
    Ok(())
}
fn netstat(_: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    Ok(())
}
fn forget_routes(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.srv.cluster().routes.write().unwrap().clear();
    o.bool("flushed", true);
    Ok(())
}
fn shard_version(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    R { m: cx.srv.cluster(), cx }.version(o)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::table;
    #[test]
    fn shards_have_a_way_for_each_command_left_to_them() {
        crate::sharding::bring_for_tests();
        for c in table::all().iter().filter(|c| !c.ends_txn()) {
            assert_eq!(at_shards(c.name).is_some(), c.at_router == AtRouter::AsksShards, "{}", c.name);
        }
    }
}
