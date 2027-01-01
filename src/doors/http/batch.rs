//! Several commands in one request, one after another or as one transaction.
use super::replies::{BSON, No, failed, first_error, problem, status, too_many, write};
use super::runner::{COMMANDS, Caller, Runner, check, in_order, name_of, no_transactions};
use crate::base::err::*;
use crate::doors::web_server::Answer;
use crate::types::bson::*;
use std::time::Duration;

/// How many commands one request can have, and the bytes of all their replies.
const MOST: usize = 100;
const MUCH: usize = 32 << 20;
/// How often a transaction runs again that came into conflict with another one.
const AGAIN: i64 = 10;

/// {"commands": [..], "$db": the database of those that name none, "transaction": true, "ordered": false}
/// Each command has its reply in `results`. After one that failed, the others don't run, unless `ordered` is false.
pub(super) fn batch(c: &Caller, run: &mut Runner, d: &[u8]) -> Result<Answer, No> {
    let b = Batch::read(c, d)?;
    if b.one && c.srv.repl.is_none() {
        return Err(no_transactions());
    }
    if let Err(full) = c.places.more(c.app, b.list.len() - 1) {
        return Ok(too_many(c.r, &full));
    }
    if b.one {
        return Ok(together(c, run, &b));
    }
    let (mut results, mut size) = (vec![], 0);
    for x in &b.list {
        let o = run.run(x).unwrap_or_else(|no| problem(no.code, &no.why));
        let bad = first_error(&o).is_some();
        size += o.len();
        // (what it did is done, so this may not look as if it had failed)
        let o = if size > MUCH { problem(BSON_OBJECT_TOO_LARGE, "The command ran, but the replies are too large together. Send fewer commands in one request, or ask for less.") } else { o };
        results.push(o);
        if bad && b.ordered || size > MUCH || !(c.there)() {
            break;
        }
    }
    Ok(write(c.r, "200 OK", reply(&results)))
}
/// A request with several commands, after all checks.
struct Batch<'a> {
    list: Vec<Vec<u8>>,
    /// They are one transaction.
    one: bool,
    ordered: bool,
    /// Those of the transaction.
    read_concern: Option<El<'a>>,
    write_concern: Option<El<'a>>,
}
impl Batch<'_> {
    fn read<'a>(c: &Caller, d: &'a [u8]) -> Result<Batch<'a>, No> {
        let bad = |why: &str| Err(No::bad(why));
        let mut all = None;
        let mut b = Batch { list: vec![], one: false, ordered: true, read_concern: None, write_concern: None };
        for e in iter(d) {
            match e.key {
                b"commands" if e.t == ARRAY => all = Some(e),
                b"$db" if e.t == STR => {}
                b"transaction" if e.t == BOOL => b.one = e.truthy(),
                b"ordered" if e.t == BOOL => b.ordered = e.truthy(),
                b"writeConcern" | b"readConcern" if e.t == DOC => {}
                k => return Err(No::bad(format!("\"{}\" is wrong here. There are: commands (a list), $db, transaction, ordered, readConcern and writeConcern.", String::from_utf8_lossy(k)))),
            }
        }
        (b.read_concern, b.write_concern) = (get(d, b"readConcern"), get(d, b"writeConcern"));
        if !b.one && (b.read_concern.is_some() || b.write_concern.is_some()) {
            return bad("readConcern and writeConcern are for a transaction. Otherwise each command has its own.");
        }
        if b.one && !b.ordered {
            return bad("A transaction is always ordered.");
        }
        let Some(all) = all else { return bad("\"commands\" has to be a list of commands.") };
        for (i, e) in iter(all.v).enumerate() {
            if i == MOST {
                return Err(No::bad(format!("A request can have {MOST} commands.")));
            }
            if e.t != DOC {
                return Err(No::bad(format!("Command {i} is no document.")));
            }
            let at = |no: No| No { why: format!("Command {i}: {}", no.why), ..no };
            b.list.push(one_of(c, e.v, get(d, b"$db"), b.one).map_err(at)?);
        }
        if b.list.is_empty() {
            return bad("\"commands\" is empty.");
        }
        Ok(b)
    }
}
/// One of the commands, checked. `db`: the database of those that name none. `inside`: it is part of a transaction.
fn one_of(c: &Caller, d: &[u8], db: Option<El>, inside: bool) -> Result<Vec<u8>, No> {
    let d = if c.r.is(BSON) { d.to_vec() } else { in_order(d, COMMANDS)? };
    let own = get(&d, b"$db").is_some();
    let x = doc(|o| {
        iter(&d).for_each(|f| o.el(&f));
        if let Some(db) = db.filter(|_| !own) {
            o.el(&db);
        }
    });
    check(c.srv, &x)?;
    if inside
        && (["commitTransaction", "abortTransaction", "endSessions", "getMore", "killCursors"].contains(&name_of(&x))
            || ["lsid", "txnNumber", "autocommit", "startTransaction", "readConcern", "writeConcern"].iter().any(|k| get(&x, k.as_bytes()).is_some()))
    {
        return Err(No::bad("the transaction of a request begins and ends by itself, so its commands can't name a session, a cursor or a concern."));
    }
    Ok(x)
}
fn reply(results: &[Vec<u8>]) -> Vec<u8> {
    doc(|o| {
        let at = o.begin_el(ARRAY, b"results");
        results.iter().enumerate().for_each(|(i, r)| o.raw(DOC, &idx(i), r));
        o.end(at);
        o.f64("ok", 1.0);
    })
}

// ---- as one transaction ----

/// Why a transaction was not done: the first error, and which command had it. The number after the last one stands for its end.
struct Failed {
    at: usize,
    error: Vec<u8>,
}
impl Failed {
    fn reply(&self) -> Vec<u8> {
        doc(|o| {
            iter(&self.error).for_each(|e| o.el(&e));
            o.int("failed", self.at as i64);
        })
    }
    /// May it work if all is done once more?
    fn passes(&self) -> bool {
        let label = |l: &str| get(&self.error, b"errorLabels").is_some_and(|x| iter(x.v).any(|x| x.as_str() == Some(l)));
        label("TransientTransactionError") && !label("UnknownTransactionCommitResult")
    }
}
/// One try of a transaction.
struct Try<'a> {
    batch: &'a Batch<'a>,
    /// Its session.
    id: &'a [u8],
    number: i64,
}
impl Try<'_> {
    /// What tells which transaction a command belongs to.
    fn mark(&self, o: &mut Vec<u8>) {
        o.doc("lsid", self.id);
        o.i64("txnNumber", self.number);
        o.bool("autocommit", false);
    }
    fn end(&self, name: &str) -> Vec<u8> {
        doc(|o| {
            o.i32(name, 1);
            o.str("$db", "admin");
            self.mark(o);
            if let Some(w) = self.batch.write_concern.filter(|_| name == "commitTransaction") {
                o.el(&w);
            }
        })
    }
    /// A command as it runs in the transaction. A cursor ends with that, so all has to be in the first batch.
    fn command(&self, i: usize, x: &[u8]) -> Vec<u8> {
        doc(|o| {
            iter(x).for_each(|e| match e.key {
                b"cursor" if name_of(x) == "aggregate" && e.t == DOC && get(e.v, b"batchSize").is_none() => {
                    let at = o.begin_el(DOC, b"cursor");
                    iter(e.v).for_each(|e| o.el(&e));
                    o.i32("batchSize", i32::MAX);
                    o.end(at);
                }
                _ => o.el(&e),
            });
            if name_of(x) == "find" && get(x, b"batchSize").is_none() {
                o.i32("batchSize", i32::MAX);
            }
            self.mark(o);
            if i == 0 {
                o.bool("startTransaction", true);
                if let Some(r) = self.batch.read_concern {
                    o.el(&r);
                }
            }
        })
    }
    /// The replies of all commands. The transaction is still open then.
    fn commands(&self, run: &mut Runner) -> Result<Vec<Vec<u8>>, Failed> {
        let (mut results, mut size) = (vec![], 0);
        for (at, x) in self.batch.list.iter().enumerate() {
            let r = run.run(&self.command(at, x)).unwrap_or_else(|no| problem(no.code, &no.why));
            size += r.len();
            let open = get(&r, b"cursor").and_then(|c| get(c.v, b"id")).is_some_and(|i| i.as_i64().unwrap_or(0) != 0);
            if let Some(error) = first_error(&r) {
                return Err(Failed { at, error });
            }
            if open || size > MUCH {
                return Err(Failed { at, error: problem(BSON_OBJECT_TOO_LARGE, "The replies of a transaction have to fit into one answer. Ask for less.") });
            }
            results.push(r);
        }
        Ok(results)
    }
    /// Carries it out. What to answer if it is done, or if nobody knows whether it is: the status and the document.
    fn go(&self, run: &mut Runner) -> Result<(&'static str, Vec<u8>), Failed> {
        let end = self.batch.list.len();
        let r = self.commands(run).and_then(|results| {
            if run.left() == 0 {
                return Err(Failed { at: end, error: problem(TIMEOUT, "The time of the key was over before the transaction could end. Nothing was done.") });
            }
            match run.run(&self.end("commitTransaction")) {
                Ok(o) if !failed(&o) => Ok(("200 OK", with_concern(reply(&results), &o))),
                Ok(error) => Err(Failed { at: end, error }),
                // whether it is done nobody knows, so nothing may look as if it weren't
                Err(no) => {
                    let error = problem(no.code, &format!("{} The transaction may have been done all the same.", no.why));
                    Ok(("500 Internal Server Error", Failed { at: end, error }.reply()))
                }
            }
        });
        if r.is_err() {
            // (if it is done all the same, this changes nothing)
            run.finish(&self.end("abortTransaction"));
        }
        r
    }
}
/// Adds what the commit says of members that haven't confirmed it.
fn with_concern(mut all: Vec<u8>, commit: &[u8]) -> Vec<u8> {
    if let Some(w) = get(commit, b"writeConcernError") {
        all.pop();
        all.el(&w);
        all.push(0);
        let len = all.len() as u32;
        all[..4].copy_from_slice(&len.to_le_bytes());
    }
    all
}
/// All commands as one transaction: each is done, or none. It has the replies only if all is done; otherwise the first error, and
/// which command had it.
fn together(c: &Caller, run: &mut Runner, batch: &Batch) -> Answer {
    let (own, last) = c.places.session(c.app);
    let id = doc(|o| o.bin("id", 4, &own));
    run.own = Some(own);
    let mut number = 0;
    loop {
        number += 1;
        let r = Try { batch, id: &id, number: last + number }.go(run);
        let again = matches!(&r, Err(e) if e.passes()) && number < AGAIN && run.left() > 0 && (c.there)();
        if again {
            std::thread::sleep(Duration::from_millis((number * number + random_bytes::<1>()[0] as i64 % 8) as u64));
            continue;
        }
        // (it may still be busy with what nobody knows the end of)
        if matches!(r, Ok(("200 OK", _))) || r.is_err() && run.left() > 0 {
            c.places.session_done(c.app, (own, last + number));
        }
        return match r {
            Ok((status, d)) => write(c.r, status, d),
            Err(e) => write(c.r, status(&e.error), e.reply()),
        };
    }
}
