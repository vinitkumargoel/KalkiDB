//! The system collections that users, roles and views show up in, and the writes to them.
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::cluster_part::{Part, part};
use crate::base::err::*;
use crate::commands::auth;
use crate::language::expr;
use crate::language::project::Proj;
use crate::language::query;
use crate::commands::rights::{self, On};
use crate::storage::people::{Role, User};
use crate::storage::store::Catalog;
use super::accounts;
use super::role::reach;
use super::said::may_give;
use super::views::views;
use std::collections::HashSet;
use std::sync::Arc;

/// The documents of a system collection that is really a view of the catalog. None: an ordinary collection.
pub fn system(cx: &Cx, name: &str) -> Res<Option<Vec<u8>>> {
    if let Some(r) = &cx.srv.repl {
        match (cx.db, name) {
            ("local", "system.replset") => return Ok(Some(r.config().map_or(vec![], |c| c.to_doc()))),
            ("config", "transactions") => return Ok(Some(cx.srv.db.sessions.docs(&cx.srv.db.log))),
            _ => {}
        }
    }
    if !name.starts_with("system.") {
        return Ok(None);
    }
    if name == "system.views" {
        let v = views(&*cx.srv.db.catalog()?, cx.db);
        return Ok(Some(v.concat()));
    }
    if cx.db != "admin" {
        return Ok(None);
    }
    let cat = cx.srv.db.catalog()?;
    Ok(Some(match name {
        "system.users" => cat.users.iter().flat_map(|u| u.to_doc()).collect(),
        "system.roles" => cat.roles.iter().flat_map(|r| r.to_doc()).collect(),
        "system.version" => {
            let mut o = vec![];
            let d = o.begin();
            o.str("_id", "featureCompatibilityVersion");
            o.str("version", crate::commands::admin::FCV);
            o.end(d);
            o
        }
        _ => return Ok(None),
    }))
}
pub const SYSTEM: [&str; 3] = ["system.version", "system.roles", "system.users"];
/// Their indexes besides the one on _id.
pub fn system_index(name: &str) -> Option<Vec<u8>> {
    let field = match name {
        "system.users" => "user",
        "system.roles" => "role",
        _ => return None,
    };
    let mut o = vec![];
    let d = o.begin();
    o.i32("v", 2);
    let k = o.begin_el(DOC, b"key");
    o.i32(field, 1);
    o.i32("db", 1);
    o.end(k);
    o.str("name", &format!("{field}_1_db_1"));
    o.bool("unique", true);
    o.end(d);
    Some(o)
}
/// The names of those that hold something, for listCollections.
pub fn system_names(cx: &Cx, cat: &Catalog) -> Vec<&'static str> {
    match cx.db {
        "admin" => {}
        "local" if cx.srv.db.log.replicated() => return vec!["oplog.rs", "system.replset"],
        "config" if cx.srv.db.log.replicated() => return vec!["transactions"],
        _ => return vec![],
    }
    let mut v = vec!["system.version"];
    if !cat.roles.is_empty() {
        v.push("system.roles");
    }
    if !cat.users.is_empty() {
        v.push("system.users");
    }
    v
}
/// Takes in users and roles that were written to ordinary collections before: how mongorestore brings them back.
pub(super) fn merge(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let db = opt_str(cx.body, "db").unwrap_or("").to_string();
    let drop = opt_bool(cx.body, "drop", false);
    for a in ["createUser", "createRole", "grantRole"].iter().chain(drop.then_some(["dropUser", "dropRole", "revokeRole"].iter()).into_iter().flatten()) {
        cx.need(On::Db(&db), a)?;
    }
    for k in ["tempUsersCollection", "tempRolesCollection"] {
        if let Some((d, c)) = opt_str(cx.body, k).and_then(|n| n.split_once('.')) {
            cx.need(On::Ns(d, c), "find")?;
        }
    }
    // whoever puts a user or a role in the place of one there is takes the old one away
    let mut replaces = true;
    for a in ["dropUser", "dropRole", "revokeRole"] {
        replaces &= cx.may(&On::Db(&db), a);
    }
    let docs = |k: &str| -> Res<Option<Vec<Vec<u8>>>> {
        let Some(ns) = opt_str(cx.body, k).filter(|n| !n.is_empty()) else { return Ok(None) };
        let Some(c) = cx.srv.db.coll(ns)? else { return Ok(Some(vec![])) };
        let d = c.read();
        let all = d.ids.all().filter_map(|r| d.doc(&cx.srv.db.log, r));
        Ok(Some(all.filter(|x| db.is_empty() || opt_str(x, "db") == Some(&db)).map(<[u8]>::to_vec).collect()))
    };
    let (users, roles) = (docs("tempUsersCollection")?, docs("tempRolesCollection")?);
    if users.is_none() && roles.is_none() {
        return bad("Must provide at least one of \"tempUsersCollection\" and \"tempRolescollection\"");
    }
    let odd = |what: &str, d: &[u8]| Err { code: BAD_VALUE, msg: format!("this is not a {what}: {}", opt_str(d, "_id").unwrap_or("?")), extra: vec![] };
    let users = users.map(|v| v.iter().map(|d| User::parse(d).ok_or_else(|| odd("user", d))).collect::<Res<Vec<_>>>()).transpose()?;
    let roles = roles.map(|v| v.iter().map(|d| Role::parse(d).ok_or_else(|| odd("role", d))).collect::<Res<Vec<_>>>()).transpose()?;
    // nobody can hand out more this way than with createUser and createRole
    for u in users.iter().flatten() {
        may_give(cx, &u.roles, "grantRole")?;
    }
    for r in roles.iter().flatten() {
        may_give(cx, &r.roles, "grantRole")?;
        if rights::is_builtin(&(r.name.clone(), r.db.clone())) {
            return bad("Cannot create roles with the same name as a built-in role");
        }
        for p in &r.privileges {
            let db = reach(&rights::parse("", p)?);
            cx.need(On::Db(db.as_deref().unwrap_or("admin")), "grantRole")?;
        }
    }
    accounts(cx, |cat| {
        let here = |d: &str| db.is_empty() || d == db;
        let there = roles.iter().flatten().any(|x| cat.roles.iter().any(|r| x.name == r.name && x.db == r.db)) || users.iter().flatten().any(|x| cat.users.iter().any(|r| x.name == r.name && x.db == r.db));
        if there && !replaces {
            return err(UNAUTHORIZED, "not authorized to replace users and roles that exist already");
        }
        if let Some(v) = roles {
            cat.roles.retain(|r| !(drop && here(&r.db)) && !v.iter().any(|x| x.name == r.name && x.db == r.db));
            cat.roles.extend(v.into_iter().map(Arc::new));
        }
        if let Some(v) = users {
            cat.users.retain(|r| !(drop && here(&r.db)) && !v.iter().any(|x| x.name == r.name && x.db == r.db));
            cat.users.extend(v.into_iter().map(Arc::new));
        }
        Ok(())
    })
}
/// Writes to admin.system.users and system.roles, which change the catalog. None: an ordinary collection.
pub fn write(cx: &mut Cx, o: &mut Vec<u8>) -> Option<Res<()>> {
    let roles = match cx.arg.as_str() {
        Some("system.users") if cx.db == "admin" => false,
        Some("system.roles") if cx.db == "admin" => true,
        _ => return None,
    };
    Some(cx.run.heavy().and_then(|_| write_to(cx, roles, o)))
}
/// Whoever may write to these collections still needs the rights that the commands for users and roles ask for. `old` and `new`: the documents
/// that go and those that come. `what`: User or Role.
fn may_write(cx: &Cx, what: &str, old: &[&Vec<u8>], new: &[&Vec<u8>]) -> Res<()> {
    // (a router that doesn't say who asks would have it done with the rights of a member)
    if part() == Part::Config && cx.srv.auth && !cx.sess.acts && cx.sess.ids.iter().any(auth::is_member) {
        return err(UNAUTHORIZED, "users and roles are only changed on behalf of a user");
    }
    let need = |db: &str, act: &str| {
        if cx.may(&On::Db(if db.is_empty() { "admin" } else { db }), act) { Ok(()) } else { err(UNAUTHORIZED, format!("not authorized on {db} to change users or roles this way: it takes the right {act}")) }
    };
    for (docs, own, give) in [(old, "drop", "revokeRole"), (new, "create", "grantRole")] {
        for d in docs {
            let db = opt_str(d, "db").unwrap_or("");
            need(db, &format!("{own}{what}"))?;
            // (what is dropped as a whole takes its roles along, as with the commands)
            if own == "drop" && !new.iter().any(|n| opt_str(n, "_id") == opt_str(d, "_id")) {
                continue;
            }
            get(d, b"roles").iter().flat_map(|r| r.items()).try_for_each(|r| need(opt_str(r.v, "db").unwrap_or(""), give))?;
            for p in get(d, b"privileges").iter().flat_map(|p| p.items()) {
                need(reach(&rights::parse("", p.v)?).as_deref().unwrap_or("admin"), give)?;
            }
            let name = (opt_str(d, "role").unwrap_or("").to_string(), db.to_string());
            if own == "create" && what == "Role" && (rights::is_builtin(&name) || matches!(db, "local" | "$external")) {
                return bad(format!("There can't be a role {}@{} beside the built-in ones", name.0, name.1));
            }
        }
    }
    Ok(())
}
fn write_to(cx: &mut Cx, roles: bool, o: &mut Vec<u8>) -> Res<()> {
    let ns = if roles { "system.roles" } else { "system.users" };
    let (mut n, mut modified) = (0, 0);
    accounts(cx, |cat| {
        let mut all: Vec<Vec<u8>> = if roles { cat.roles.iter().map(|r| r.to_doc()).collect() } else { cat.users.iter().map(|u| u.to_doc()).collect() };
        let was = all.clone();
        match cx.name {
            "insert" => {
                for d in cx.docs("documents")?.0 {
                    let id = format!("{}.{}", opt_str(d, "db").unwrap_or(""), opt_str(d, if roles { "role" } else { "user" }).unwrap_or(""));
                    if all.iter().any(|x| opt_str(x, "_id") == Some(&id)) {
                        return err(DUP, format!("E11000 duplicate key error collection: admin.{ns} index: _id_ dup key: {{ _id: \"{id}\" }}"));
                    }
                    all.push(d.to_vec());
                    n += 1;
                }
            }
            "delete" => {
                for s in cx.docs("deletes")?.0 {
                    let f = cx.filter(get(s, b"q"))?;
                    let mut left = if opt_int(s, "limit", 0) == 1 { 1 } else { usize::MAX };
                    all.retain(|d| {
                        let hit = left > 0 && f.matches(d);
                        left -= hit as usize;
                        n += hit as i64;
                        !hit
                    });
                }
            }
            _ => {
                for s in cx.docs("updates")?.0 {
                    let f = cx.filter(get(s, b"q"))?;
                    let Some(u) = get(s, b"u") else { return crate::base::err::missing("update.updates.u") };
                    let u = crate::pipeline::update::read(&u, get(s, b"arrayFilters"))?;
                    let most = if opt_bool(s, "multi", false) { usize::MAX } else { 1 };
                    // there is no building a user or a role out of a query, and saying nothing would look like success
                    if opt_bool(s, "upsert", false) && !all.iter().any(|d| f.matches(d)) {
                        return bad(format!("upsert is not supported on admin.{ns}"));
                    }
                    for d in all.iter_mut().filter(|d| f.matches(d)).take(most) {
                        let (new, wrote) = u.apply(d, &f, false)?;
                        n += 1;
                        modified += (wrote || new != *d) as i64;
                        *d = new;
                    }
                }
            }
        }
        let (before, after): (HashSet<&Vec<u8>>, HashSet<&Vec<u8>>) = (was.iter().collect(), all.iter().collect());
        let new: Vec<&Vec<u8>> = all.iter().filter(|d| !before.contains(d)).collect();
        let old: Vec<&Vec<u8>> = was.iter().filter(|d| !after.contains(d)).collect();
        if roles && let Some(v) = all.iter().map(|d| Role::parse(d).map(Arc::new)).collect() {
            may_write(cx, "Role", &old, &new)?;
            cat.roles = v;
        } else if !roles && let Some(v) = all.iter().map(|d| User::parse(d).map(Arc::new)).collect() {
            may_write(cx, "User", &old, &new)?;
            cat.users = v;
        } else {
            return bad(format!("this would leave a document in {ns} that is not a complete {}", if roles { "role" } else { "user" }));
        }
        Ok(())
    })?;
    o.int("n", n);
    if cx.name == "update" {
        o.int("nModified", modified);
    }
    Ok(())
}
/// Reads a system collection with what an ordinary find, count or distinct would ask of it.
pub fn stages(b: &[u8]) -> Res<V<'static>> {
    let mut v = vec![];
    let mut add = |name: &str, t: u8, val: &[u8]| {
        let mut o = vec![];
        let d = o.begin();
        o.raw(t, name.as_bytes(), val);
        o.end(d);
        v.push(V::own(DOC, o));
    };
    if let Some(f) = get(b, b"filter").filter(|f| f.t == DOC && !is_empty(f.v)) {
        query::parse_match(f.v)?;
        add("$match", DOC, f.v);
    }
    let shown = get(b, b"projection").filter(|p| p.t == DOC && !is_empty(p.v));
    if let Some(p) = shown {
        // it has to be right for a find first, and for the stage it becomes after that
        let vars = opt_doc(b, "let");
        expr::giving(iter(vars).filter_map(|e| key_str(e.key).ok()), || expr::folding("", || Proj::parse(p.v, true)))?;
    }
    if let Some(s) = get(b, b"sort").filter(|s| s.t == DOC && !is_empty(s.v) && get(s.v, b"$natural").is_none()) {
        add("$sort", DOC, s.v);
    }
    for (k, name) in [("skip", "$skip"), ("limit", "$limit")] {
        match opt_int(b, k, 0) {
            0 => {}
            n if n < 0 => return bad(format!("BSON field '{k}' value must be >= 0, actual value '{n}'")),
            n => add(name, I64, &n.to_le_bytes()),
        }
    }
    if let Some(p) = shown {
        add("$project", DOC, p.v);
    }
    Ok(V::array(v))
}
