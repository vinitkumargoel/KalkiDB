//! What commands waited for and what the server does by itself, as documents: for the profiler, currentOp, serverStatus and the
//! dashboard. base/waits.rs measures it.
use crate::base::waits::{self, Holder, Now, Waited};
use crate::commands::server;
use crate::types::bson::*;

fn put_holder(by: Option<Holder>, o: &mut Vec<u8>) {
    let name = match by {
        None => return,
        Some(Holder::Reads) => "reads",
        Some(Holder::Work(w)) => w,
        Some(Holder::Command(i)) => server::names()[i],
    };
    o.str("by", name);
}
/// Adds what the running command has waited for, if anything. `part`: only what no earlier part of it has told.
pub fn put(o: &mut Vec<u8>, part: bool) {
    waits::account(part).into_iter().for_each(|all| put_waits(o, all));
}
pub fn put_waits(o: &mut Vec<u8>, all: impl Iterator<Item = Waited>) {
    let mut all = all.peekable();
    if all.peek().is_none() {
        return;
    }
    let d = o.begin_el(DOC, b"waits");
    for x in all {
        let w = o.begin_el(DOC, x.why.as_bytes());
        o.i64("micros", x.micros as i64);
        put_holder(x.by, o);
        o.end(w);
    }
    o.end(d);
}
/// Adds what a listed command waits for now, and says whether that is a lock of any kind.
pub fn put_now(n: &Now, o: &mut Vec<u8>) -> bool {
    let Some((w, lock)) = n.get() else { return false };
    let d = o.begin_el(DOC, b"waitingFor");
    o.str("reason", w.why);
    put_holder(w.by, o);
    o.i64("micros", w.micros as i64);
    o.end(d);
    lock
}
/// All waits since the start.
pub fn put_totals(o: &mut Vec<u8>) {
    for t in waits::totals() {
        let d = o.begin_el(DOC, t.why.as_bytes());
        o.i64("count", t.count as i64);
        o.i64("totalMicros", t.micros as i64);
        o.i64("longestMicros", t.longest as i64);
        o.end(d);
    }
}
/// How often each kind of work ran and how long it took.
pub fn put_work(o: &mut Vec<u8>) {
    for (name, d) in waits::works() {
        let x = o.begin_el(DOC, name.as_bytes());
        o.i64("runs", d.runs as i64);
        o.i32("running", d.running as i32);
        o.i64("totalMicros", d.micros as i64);
        o.i64("longestMicros", d.longest.0 as i64);
        o.i64("lastMicros", d.last.0 as i64);
        if d.runs > 0 {
            o.date("longestAt", d.longest.1);
            o.date("lastAt", d.last.1);
        }
        o.end(x);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::waits::{Why, Work, wait, work};
    #[test]
    fn a_command_is_named_that_was_in_the_way() {
        for (name, by) in [("delete", "delete"), ("aggregate", "aggregate"), ("noSuchCommand", "")] {
            waits::begin(server::place(name));
            drop(wait(Why::Collection, waits::doing(), false));
            std::thread::sleep(std::time::Duration::from_millis(3));
            let w = wait(Why::Transaction, waits::doing(), false);
            std::thread::sleep(std::time::Duration::from_millis(1));
            drop(w);
            let mut o = vec![];
            let d = o.begin();
            put(&mut o, false);
            o.end(d);
            assert_eq!(get_path(&o, b"waits.transaction.by").and_then(|e| e.as_str()).unwrap_or(""), by);
            waits::over();
        }
        let _w = work(Work::Clean);
        let mut o = vec![];
        let d = o.begin();
        put_work(&mut o);
        o.end(d);
        assert!(get_path(&o, b"cleaning.running").and_then(|e| e.as_i64()) >= Some(1));
    }
}
