//! The command temporaryS3Keys, with which the dashboard and scripts make temporary keys for whoever is signed in, see those that are
//! about, and end them early.
use super::{LEAST, MOST, MOST_OF_USER, SEEN, Seen, USUAL, Wish, end, ended, from_user, kept, tell};
use crate::base::clock::now_ms;
use crate::base::cluster_part::{Part, part};
use crate::base::err::*;
use crate::base::report;
use crate::commands::cmd::{Cx, Server, Session};
use crate::commands::rights::On;
use crate::doors::run;
use crate::doors::s3::keys::KIND;
use crate::doors::web_server::lock;
use crate::storage::people::User;
use crate::types::bson::*;

const ACTIONS: [&str; 3] = ["create", "list", "end"];

/// "create" gives the secret and the token, which nothing shows again. "list" has those that this server made or was shown since it
/// started. "end" takes `id`, or `of` for all that come from one key or one user.
pub fn command(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if part() != Part::None {
        return bad("S3 keys can't be used with a sharded cluster yet.");
    }
    if !cx.srv.auth {
        return bad("Temporary keys need a server that asks for a sign-in. Start it with --auth.");
    }
    let what = cx.arg.as_str().unwrap_or("");
    if !ACTIONS.contains(&what) {
        return bad(format!("temporaryS3Keys has to be one of: {}.", ACTIONS.join(", ")));
    }
    check_fields(cx.body, what)?;
    let body = cx.body;
    let done = run::as_sender(cx, "temporaryS3Keys", |srv, sess, o| {
        let me = srv.db.catalog()?.users.iter().find(|u| sess.ids.contains(&u.id)).map(|u| User::clone(u));
        match what {
            "create" => create(srv, sess, &me.ok_or_else(|| fault(UNAUTHORIZED, "Only a user of this database can make a temporary key."))?, body, o),
            "list" => list(srv, sess, me.as_ref(), body, o),
            _ => end_some(srv, sess, me.as_ref(), body),
        }
    })?;
    o.extend(done);
    Ok(())
}
fn check_fields(body: &[u8], what: &str) -> Res<()> {
    for e in iter(body).skip(1) {
        let fits = match e.key {
            b"label" | b"policy" => what == "create" && e.t == STR,
            b"seconds" => what == "create" && e.as_i64().is_some(),
            b"id" | b"of" => what == "end" && e.t == STR,
            b"lsid" | b"txnNumber" | b"writeConcern" | b"readConcern" | b"comment" | b"maxTimeMS" | b"apiVersion" | b"apiStrict" | b"apiDeprecationErrors" => true,
            k => matches!(k, b"$db" | b"$clusterTime" | b"$readPreference" | b"$client"),
        };
        if !fits {
            return bad(format!(
                "\"{}\" has no place in \"{what}\", or is wrong. \"create\" takes label, seconds and policy (JSON, as text), and \"end\" takes id, or of: a key's id or name@database.",
                String::from_utf8_lossy(e.key)
            ));
        }
    }
    Ok(())
}
fn name_of(u: &User) -> String {
    format!("{}@{}", u.name, u.db)
}
fn create(srv: &Server, sess: &Session, me: &User, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    // (an agent or a program of the HTTP API has a key of another kind, whose own limits this would not know)
    if me.settings_field().is_some() {
        return err(UNAUTHORIZED, "Only a person can make a temporary key here. A program asks for one with AssumeRole.");
    }
    let name = opt_str(body, "label").unwrap_or("").trim();
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
        return bad("The name needs 1 to 64 characters.");
    }
    let w = Wish { name, seconds: opt_int(body, "seconds", USUAL), policy: opt_str(body, "policy").filter(|p| !p.is_empty()) };
    let m = from_user(srv, me, &w).map_err(|no| {
        let code = match &no.status[..3] {
            "403" => UNAUTHORIZED,
            "503" => NOT_PRIMARY,
            _ => BAD_VALUE,
        };
        fault(code, no.why)
    })?;
    tell(&m, name, &super::Parent::User(me.name.clone(), me.db.clone()), sess.client);
    o.str("id", &m.id);
    o.str("secret", &m.secret);
    o.str("token", &m.token);
    o.date("expires", m.ends);
    Ok(())
}
/// Whoever may see keys sees all, and everyone else those of their own.
fn list(srv: &Server, sess: &mut Session, me: Option<&User>, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let all = run::may_see_users(srv, sess, body).is_ok();
    let me = me.map(name_of);
    // (the labels of the keys that they come from)
    let labels: Vec<(String, String)> = srv.db.catalog()?.users.iter().filter_map(|u| Some((KIND.settings(u)?, u))).map(|(d, u)| (u.name[KIND.user.len()..].into(), opt_str(d, "label").unwrap_or("").into())).collect();
    let now = now_ms();
    // (another member may have ended some)
    let over: std::collections::HashMap<String, i64> = kept(&*srv.db.catalog()?).map(ended).unwrap_or_default().into_iter().map(|e| (e.what, e.at)).collect();
    let holds = |id: &String, s: &Seen| s.ends > now && !s.ended && !over.contains_key(id) && over.get(&s.parent.name()).is_none_or(|at| s.made > *at);
    let seen = lock(&SEEN);
    let mut l: Vec<(&String, &Seen)> = seen.iter().filter(|(id, s)| holds(id, s) && (all || Some(s.parent.name()) == me)).collect();
    l.sort_by_key(|(id, s)| (std::cmp::Reverse(s.made), *id));
    let one = |(id, s): &(&String, &Seen)| {
        let of = s.parent.name();
        V::own(
            DOC,
            doc(|o| {
                o.str("id", id);
                o.str("label", &s.name);
                o.str("of", &of);
                if let Some((_, l)) = labels.iter().find(|l| l.0 == of) {
                    o.str("key", l);
                }
                o.date("created", s.made);
                o.date("expires", s.ends);
                o.i64("calls", s.calls);
                if let Some(ip) = s.from {
                    o.date("last", s.last);
                    o.str("from", &ip.to_string());
                }
            }),
        )
    };
    o.raw(ARRAY, b"keys", &V::array(l.iter().map(one)).b);
    Ok(())
}
/// Everyone may end their own, and others' whoever may change keys.
fn end_some(srv: &Server, sess: &mut Session, me: Option<&User>, body: &[u8]) -> Res<()> {
    let (id, of) = (opt_str(body, "id"), opt_str(body, "of"));
    let (what, whose) = match (id, of) {
        (Some(id), None) if super::is(id) => (id, lock(&SEEN).get(id).map(|s| s.parent.name())),
        (None, Some(of)) if !of.is_empty() => (of, Some(of.to_string())),
        _ => return bad("\"end\" takes the id of a temporary key, or of: a key's id or name@database."),
    };
    let own = whose.is_some() && whose == me.map(name_of);
    if !own {
        run::with_rights(srv, sess, body, "$external", |cx| cx.need(On::Db("$external"), "changeCustomData"))?;
    }
    let there = of.is_none_or(|of| {
        srv.db.catalog().is_ok_and(|c| c.users.iter().any(|u| name_of(u) == of || KIND.settings(u).is_some() && u.name[KIND.user.len()..] == *of))
    });
    if !there {
        return err(USER_NOT_FOUND, "There is no such key or user.");
    }
    // (of an id that this server has not seen it isn't known how long it lasts, nor whether a user is behind it)
    let most = if of.is_some_and(|o| o.contains('@')) { MOST_OF_USER } else { MOST };
    let ends = id.and_then(|i| lock(&SEEN).get(i).map(|s| s.ends)).unwrap_or(now_ms() + most * 1000);
    end(srv, what, whose.as_deref().unwrap_or(""), own, ends)?;
    let by = me.map_or(String::new(), |u| format!(" by {}", u.name));
    report::say('I', "ACCESS", &format!("temporary S3 key{} {what} ended early{by}", if id.is_some() { "" } else { "s of" }));
    Ok(())
}
const _: () = assert!(LEAST < USUAL && USUAL < MOST_OF_USER);
