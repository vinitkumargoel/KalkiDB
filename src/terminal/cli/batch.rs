//! Any command, and several of them, also in a transaction.
use crate::terminal::cli::manage::plain;
use crate::terminal::cli::output::{documents, json, list, show};
use crate::terminal::cli::wire::Wire;
use crate::terminal::cli::write::wrong;
use crate::terminal::cli::{Asked, Done, Fail, REFUSED, TRIES, UNREACHABLE, usage};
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
    let (done, mut bad) = loop {
        tries += 1;
        let (done, bad) = one_try(w, &all, &Mode { txn: lsid.as_deref().map(|s| (s, tries)), unordered: a.has("--unordered") });
        if whole && tries < TRIES && bad.as_ref().is_some_and(|f| f.labelled("TransientTransactionError")) {
            std::thread::sleep(Duration::from_millis(20 << tries));
            continue;
        }
        break (done, bad);
    };
    // the commit was sent, and nobody said what became of it
    let unknown = bad.as_ref().is_some_and(|f| f.unsure);
    if unknown && let Some(f) = &mut bad {
        f.msg = format!("it is not known whether the transaction was committed: look at the data before you send it again. {}", f.msg);
    }
    show(&doc(|o| {
        o.i32("ok", bad.is_none() as i32);
        if whole {
            if unknown { o.raw(NULL, b"committed", &[]) } else { o.bool("committed", bad.is_none()) }
        }
        if bad.is_some() && !unknown {
            o.int("stoppedAt", done.len().saturating_sub(1) as i64);
        }
        list(o, "results", done.into_iter());
    }))?;
    Ok(bad)
}
/// How the commands of a batch are sent.
struct Mode<'a> {
    /// The session and the number of the transaction that holds them all.
    txn: Option<(&'a [u8], usize)>,
    /// Later commands are sent although one failed.
    unordered: bool,
}
impl Mode<'_> {
    /// Adds what makes a command part of the transaction.
    fn mark(&self, o: &mut Vec<u8>, first: bool) {
        let Some((session, number)) = self.txn else { return };
        o.doc("lsid", session);
        o.i64("txnNumber", number as i64);
        o.bool("autocommit", false);
        if first {
            o.bool("startTransaction", true);
        }
    }
}
/// Sends the commands once: the replies up to where it stopped, and the first thing that went wrong.
fn one_try(w: &mut Wire, all: &[(String, Vec<u8>)], mode: &Mode) -> (Vec<Vec<u8>>, Option<Fail>) {
    let (mut done, mut bad) = (vec![], None);
    let go_on = mode.unordered && mode.txn.is_none();
    for (i, (db, body)) in all.iter().enumerate() {
        let r = w.call(
            db,
            &doc(|o| {
                iter(body).for_each(|e| o.el(&e));
                mode.mark(o, i == 0);
            }),
        );
        let (reply, failed, lost) = match r {
            Ok(d) => {
                let f = wrong(&d);
                (d, f, false)
            }
            Err(f) if f.reply.is_empty() => {
                let reply = doc(|o| {
                    o.i32("ok", 0);
                    o.str("errmsg", &f.msg)
                });
                let lost = f.exit != REFUSED;
                (reply, Some(f), lost)
            }
            Err(f) => {
                let lost = f.exit != REFUSED;
                (f.reply.clone(), Some(f), lost)
            }
        };
        done.push(reply);
        let stop = lost || failed.is_some() && !go_on;
        // later errors don't hide the first
        bad = bad.or(failed);
        if stop {
            break;
        }
    }
    if mode.txn.is_some() && !all.is_empty() {
        bad = end(w, mode, bad);
    }
    (done, bad)
}
/// Commits the transaction, or gives it up when something went wrong.
fn end(w: &mut Wire, mode: &Mode, bad: Option<Fail>) -> Option<Fail> {
    let command = |name: &str| {
        doc(|o| {
            o.i32(name, 1);
            mode.mark(o, false);
        })
    };
    if bad.is_some() {
        drop(w.call("admin", &command("abortTransaction")));
        return bad;
    }
    // a commit may be sent again: it happens once
    let mut r = w.call("admin", &command("commitTransaction"));
    let lost = |r: &Done<Vec<u8>>| r.as_ref().is_err_and(|f| f.exit == UNREACHABLE || f.labelled("UnknownTransactionCommitResult"));
    if lost(&r) {
        w.afresh();
        r = w.call("admin", &command("commitTransaction"));
    }
    let unsure = lost(&r);
    match r {
        Ok(d) => wrong(&d),
        Err(f) => Some(Fail { unsure, ..f }),
    }
}
impl Fail {
    fn labelled(&self, label: &str) -> bool {
        get(&self.reply, b"errorLabels").is_some_and(|l| iter(l.v).any(|e| e.as_str() == Some(label)))
    }
}
