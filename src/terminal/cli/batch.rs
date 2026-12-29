//! Any command, and several of them, also in a transaction.
use crate::terminal::cli::manage::plain;
use crate::terminal::cli::output::{documents, json, list, show};
use crate::terminal::cli::wire::Wire;
use crate::terminal::cli::write::wrong;
use crate::terminal::cli::{Asked, Done, Fail, REFUSED, TRIES, usage};
use crate::types::bson::*;
use std::time::Duration;

/// A command and its database: the one in "$db", or else the one that the command line names.
fn placed(d: &[u8], db: Option<&str>) -> Done<(String, Vec<u8>)> {
    let Some(db) = opt_str(d, "$db").or(db) else { return usage("the command names no database: put it before the command, or in \"$db\". Commands for the whole server go to admin") };
    if iter(d).next().is_none_or(|e| e.key.starts_with(b"$")) {
        return usage("the first field has to be the name of a command, as in {\"dbStats\": 1}. kalkidb run admin '{\"listCommands\": 1}' lists them");
    }
    Ok((db.into(), doc(|o| iter(d).filter(|e| e.key != b"$db").for_each(|e| o.el(&e)))))
}
pub(super) fn any(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    a.need(0, "a command")?;
    let (db, s) = if a.words.len() == 2 { (a.word(0), &a.words[1]) } else { (w.db(), &a.words[0]) };
    let c = json("the command", s, &[DOC])?;
    let (db, body) = placed(&c.b, db)?;
    plain(w, &db, &body)
}
pub(super) fn batch(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let all = documents("the commands", a.need(0, "the commands")?)?;
    let all: Vec<_> = all.iter().map(|d| placed(d, w.db())).collect::<Done<_>>()?;
    // nothing is sent when one of them is not allowed
    for (_, b) in &all {
        w.allowed(b)?;
    }
    let whole = a.has("--transaction");
    let lsid = whole.then(|| doc(|o| o.bin("id", 4, &new_uuid())));
    let mut tries = 0;
    let (done, at, bad) = loop {
        tries += 1;
        let (mut done, mut bad) = (vec![], None);
        let begun = |o: &mut Vec<u8>, first: bool| {
            if let Some(s) = &lsid {
                o.doc("lsid", s);
                o.i64("txnNumber", tries as i64);
                o.bool("autocommit", false);
                if first {
                    o.bool("startTransaction", true);
                }
            }
        };
        let mut at = 0;
        for (i, (db, body)) in all.iter().enumerate() {
            at = i;
            let r = w.call(
                db,
                &doc(|o| {
                    iter(body).for_each(|e| o.el(&e));
                    begun(o, i == 0);
                }),
            );
            match r {
                Ok(d) => {
                    let f = wrong(&d);
                    done.push(d);
                    if f.is_some() {
                        // later errors don't hide the first
                        bad = bad.or(f);
                        if whole || !a.has("--unordered") {
                            break;
                        }
                    }
                }
                Err(f) => {
                    done.push(if f.reply.is_empty() {
                        doc(|o| {
                            o.i32("ok", 0);
                            o.str("errmsg", &f.msg)
                        })
                    } else {
                        f.reply.clone()
                    });
                    let lost = f.exit != REFUSED;
                    bad = bad.or(Some(f));
                    if lost || whole || !a.has("--unordered") {
                        break;
                    }
                }
            }
        }
        if whole && !all.is_empty() {
            let end = |name: &str| {
                doc(|o| {
                    o.i32(name, 1);
                    begun(o, false);
                })
            };
            match bad {
                Some(_) => drop(w.call("admin", &end("abortTransaction"))),
                None => {
                    // a commit may be sent again: it happens once
                    let mut r = w.call("admin", &end("commitTransaction"));
                    if r.as_ref().is_err_and(|f| f.labelled("UnknownTransactionCommitResult")) {
                        r = w.call("admin", &end("commitTransaction"));
                    }
                    bad = match r {
                        Ok(d) => wrong(&d),
                        Err(f) => Some(f),
                    };
                }
            }
        }
        if whole && tries < TRIES && bad.as_ref().is_some_and(|f| f.labelled("TransientTransactionError")) {
            std::thread::sleep(Duration::from_millis(20 << tries));
            continue;
        }
        break (done, at, bad);
    };
    show(&doc(|o| {
        o.i32("ok", bad.is_none() as i32);
        if whole {
            o.bool("committed", bad.is_none());
        }
        if bad.is_some() {
            o.int("stoppedAt", at as i64);
        }
        list(o, "results", done.into_iter());
    }))?;
    Ok(bad)
}
impl Fail {
    fn labelled(&self, label: &str) -> bool {
        get(&self.reply, b"errorLabels").is_some_and(|l| iter(l.v).any(|e| e.as_str() == Some(label)))
    }
}
