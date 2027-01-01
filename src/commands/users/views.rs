//! The views of a database, and who may make one.
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::commands::rights::On;
use crate::storage::store::Catalog;

/// The documents of system.views: a database's views.
pub fn views(cat: &Catalog, db: &str) -> Vec<Vec<u8>> {
    let pre = format!("{db}.");
    let all = cat.colls.range(pre.clone()..).take_while(|(k, _)| k.starts_with(&pre));
    all.filter_map(|(ns, c)| Some((ns, c.options().view.clone()?, c.rule)))
        .map(|(ns, v, rule)| {
            let mut o = vec![];
            let d = o.begin();
            o.str("_id", ns);
            o.str("viewOn", &v.on);
            o.raw(ARRAY, b"pipeline", &v.pipeline);
            if let Some(r) = rule {
                o.doc("collation", &r.to_doc());
            }
            o.end(d);
            o
        })
        .collect()
}
/// The rights check for creating a collection: whoever may insert into it may also create it, unless it is a view.
pub fn may_create(cx: &mut Cx, name: &str) -> Res<()> {
    let view = get(cx.body, b"viewOn").is_some_and(|e| e.t == STR);
    if view || !cx.may(&On::Ns(cx.db, name), "insert") {
        cx.need(On::Ns(cx.db, name), "createCollection")?;
    }
    if opt_bool(cx.body, "capped", false) {
        cx.need(On::Ns(cx.db, name), "convertToCapped")?;
    }
    may_show(cx, name)
}
/// A view lets others read what its maker may read. So who could read the view may only make or change it with the rights to
/// read what it shows.
pub fn may_show(cx: &mut Cx, name: &str) -> Res<()> {
    // (a null changes nothing, so it is as good as nothing: with one of the two alone, the other is that of the present view)
    let given = |k: &[u8]| get(cx.body, k).is_some_and(|e| e.t != NULL);
    if cx.srv.auth && cx.name == "collMod" && given(b"viewOn") != given(b"pipeline") {
        return err(INVALID_OPTIONS, "Must specify both 'viewOn' and 'pipeline' when modifying a view and auth is enabled");
    }
    let Some(on) = opt_str(cx.body, "viewOn").filter(|v| !v.is_empty()) else { return Ok(()) };
    if !cx.srv.auth || !cx.may(&On::Ns(cx.db, name), "find") {
        return Ok(());
    }
    // (a view without a pipeline shows all of what it is on, which has to be allowed all the same)
    let p = get(cx.body, b"pipeline").filter(|p| p.t == ARRAY).unwrap_or(El { t: ARRAY, key: b"", v: EMPTY });
    if crate::commands::seen::asks_others(&cx.sess.users, &p) {
        cx.need(On::Cluster, "listSessions")?;
    }
    crate::commands::cmd::reads(cx.db, on, &p)?.iter().try_for_each(|(db, c, act)| cx.need(On::Ns(db, c), act))
}
