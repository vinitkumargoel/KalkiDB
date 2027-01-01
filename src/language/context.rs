//! What expressions depend on besides their document and their variables.
//!
//! It is kept for each thread and not handed on as an argument: the functions that read the operators have a common form, and what they
//! ask for here only a few of them need. All of it is in three places. [`COMMAND`] is set when a command begins. [`READING`] and
//! [`AROUND`] change while expressions are read, and only for as long as a function given to one of these functions runs: afterwards, and
//! also after a panic, everything is as it was. The names in [`Around::given`] and the roles are the exception. They stay until the next
//! command.
use crate::base::err::*;
use crate::base::work;
use crate::language::expr::{Ex, resolve_v};
use crate::types::bson::*;
use crate::types::build::EMPTY_ARRAY;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

/// What stays the same for a whole command.
struct Command {
    /// $$NOW.
    now: Cell<i64>,
    /// The time of the replica set when the command began; 0 on a single server.
    cluster: Cell<u64>,
    in_txn: Cell<bool>,
    /// The bytes of the constants that a command has worked out so far, and which command that is.
    settled: Cell<(u64, usize)>,
}
/// What stands around the expression that is being read.
struct Reading {
    /// Is this for $redact, where $$ROOT is another document than $$CURRENT, and which has variables of its own?
    apart: Cell<bool>,
    /// Are the values of a command's own variables being read?
    early: Cell<bool>,
    stored: Cell<Stored>,
    /// Is it in a stage that MongoDB's newer engine runs? See `slots.rs`.
    slots: Cell<bool>,
    /// Is it in a pipeline that updates documents?
    updates: Cell<bool>,
    /// May the filter being read have a $where? If not, why.
    no_where: Cell<Option<&'static str>>,
    /// What the stages read so far tell the next one, and what the parts read so far ask for: bits of `meta.rs`.
    known: Cell<u8>,
    /// What those have that came in from other pipelines just before: `known` holds for the others alone.
    joined: Cell<u8>,
    /// What was asked for and they lack.
    lacks: Cell<Option<&'static str>>,
    asked: Cell<u8>,
    /// Is there a $search or a $vectorSearch among the stages read so far? Only then do documents have the score of one.
    searched: Cell<bool>,
}
/// What of it has memory of its own. It is not in [`Reading`], because a thread must ask before each look at such a value whether it has been
/// dropped already, and every operator on dates asks for `slots` when it runs: with both in one struct `$dateToString` took 5% longer.
struct Around {
    /// The roles of the user whose command runs.
    roles: RefCell<Option<Arc<V<'static>>>>,
    /// Names of the variables the caller will give values, and those that are known already.
    given: RefCell<Given>,
    /// The variables of the operators around the expression.
    scopes: RefCell<Vec<Scope>>,
    /// The first error in working out a constant part, which counts only once everything is read.
    fault: RefCell<Fold>,
}
thread_local! {
    static COMMAND: Command = const { Command { now: Cell::new(0), cluster: Cell::new(0), in_txn: Cell::new(false), settled: Cell::new((0, 0)) } };
    static READING: Reading = const {
        Reading {
            apart: Cell::new(false),
            early: Cell::new(false),
            stored: Cell::new(Stored::No),
            slots: Cell::new(false),
            updates: Cell::new(false),
            no_where: Cell::new(Some(NO_WHERE)),
            known: Cell::new(0),
            joined: Cell::new(!0),
            lacks: Cell::new(None),
            asked: Cell::new(0),
            searched: Cell::new(false),
        }
    };
    static AROUND: Around = const {
        Around {
            roles: RefCell::new(None),
            given: RefCell::new(Given::NONE),
            scopes: RefCell::new(vec![]),
            fault: RefCell::new(Fold::Off),
        }
    };
}
/// Does something when it goes out of scope.
struct Finally<F: FnMut()>(F);
impl<F: FnMut()> Drop for Finally<F> {
    fn drop(&mut self) {
        (self.0)()
    }
}
/// Runs `f` with another value in this place, and gives also what the value was at the end.
fn during<V: Copy + 'static, T>(place: fn(&Reading) -> &Cell<V>, v: V, f: impl FnOnce() -> T) -> (T, V) {
    let was = READING.with(|r| place(r).replace(v));
    let _back = Finally(|| READING.with(|r| place(r).set(was)));
    (f(), READING.with(|r| place(r).get()))
}

/// Runs `f`, which reads a pipeline: no search has been read yet.
pub fn unsearched<T>(f: impl FnOnce() -> T) -> T {
    during(|r| &r.searched, false, f).0
}
/// Notes that the pipeline being read has a search.
pub fn set_searched() {
    READING.with(|r| r.searched.set(true));
}
pub fn searched() -> bool {
    READING.with(|r| r.searched.get())
}

// ---- the command ----

/// Fixes $$NOW for the command that is starting.
pub fn set_now(ms: i64) {
    COMMAND.with(|c| c.now.set(ms));
}
#[inline]
pub fn now() -> i64 {
    COMMAND.with(|c| c.now.get())
}
/// Fixes $$CLUSTER_TIME for the command that is starting.
pub fn set_cluster_time(ts: u64) {
    COMMAND.with(|c| c.cluster.set(ts));
}
/// That time, for another thread that works for the command.
pub fn cluster_time() -> u64 {
    COMMAND.with(|c| c.cluster.get())
}
/// Says whether the command that is starting belongs to a transaction, where some stages can't be.
pub fn set_in_txn(on: bool) {
    COMMAND.with(|c| c.in_txn.set(on));
}
pub fn in_txn() -> bool {
    COMMAND.with(|c| c.in_txn.get())
}
/// The bytes of a timestamp for this moment, each one later than the last.
pub fn stamp() -> [u8; 8] {
    // no two may be equal, whichever thread asks and for whichever database
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let new = |last: u64| (last + 1).max((now() as u64 / 1000) << 32 | 1);
    let order = std::sync::atomic::Ordering::Relaxed;
    let mut last = LAST.load(order);
    while let Err(l) = LAST.compare_exchange_weak(last, new(last), order, order) {
        last = l;
    }
    new(last).to_le_bytes()
}
/// Reads something that is part of an update.
pub fn updating<T>(f: impl FnOnce() -> T) -> T {
    during(|r| &r.updates, true, f).0
}
pub fn updates() -> bool {
    READING.with(|r| r.updates.get())
}
/// The bytes of constants that this command has worked out.
fn settled() -> usize {
    let (command, sum) = COMMAND.with(|c| c.settled.get());
    if command == work::serial() { sum } else { 0 }
}
/// Values that take little to write down can be large: only so much is worked out before a command begins.
pub(super) fn may_settle() -> bool {
    settled() <= 64 << 20
}
pub(super) fn has_settled(bytes: usize) {
    let sum = settled() + bytes;
    COMMAND.with(|c| c.settled.set((work::serial(), sum)));
}

// ---- where an expression stands ----

/// Is it an expression for the catalog that is being read?
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Stored {
    No,
    /// A client gives it.
    Given,
    /// The catalog has it. It was checked when it came there, and nothing in it may keep the server from starting.
    Read,
}
pub(super) fn stored() -> Stored {
    READING.with(|r| r.stored.get())
}
/// Reads expressions that stay in the catalog.
pub fn to_store<T>(f: impl FnOnce() -> T) -> T {
    during(|r| &r.stored, if stored() == Stored::Read { Stored::Read } else { Stored::Given }, f).0
}
/// Reads expressions that the catalog holds.
pub fn from_store<T>(f: impl FnOnce() -> T) -> T {
    during(|r| &r.stored, Stored::Read, f).0
}
/// Reads expressions for `Ex::run_within`.
pub fn apart<T>(f: impl FnOnce() -> T) -> T {
    during(|r| &r.apart, true, f).0
}
pub(super) fn is_apart() -> bool {
    READING.with(|r| r.apart.get())
}
/// Reads the values of a command's variables, for which the variables of the system aren't there yet.
pub fn early<T>(f: impl FnOnce() -> T) -> T {
    during(|r| &r.early, true, f).0
}
pub(super) fn is_early() -> bool {
    READING.with(|r| r.early.get())
}
/// Runs `f` with a function that says from then on whether it is about the newer engine.
pub(super) fn slotted<T>(f: impl FnOnce(&dyn Fn(bool)) -> T) -> T {
    during(|r| &r.slots, in_slots(), || f(&|on| READING.with(|r| r.slots.set(on)))).0
}
#[inline]
pub(super) fn in_slots() -> bool {
    READING.with(|r| r.slots.get())
}
pub const NO_WHERE: &str = "$where is not allowed in this context";
/// Reads a filter that may have a $where, or may not for the reason given.
pub(super) fn with_where<T>(why: Option<&'static str>, f: impl FnOnce() -> T) -> T {
    during(|r| &r.no_where, why, f).0
}
pub(super) fn no_where() -> Option<&'static str> {
    READING.with(|r| r.no_where.get())
}
/// What the documents carry when they come to the part that is being read.
pub fn known() -> u8 {
    READING.with(|r| r.known.get())
}
/// Says so for the next part, up to the end of the `knowing` around it.
pub fn set_known_meta(what: u8) {
    READING.with(|r| r.known.set(what));
}
/// Reads a part whose documents carry only what `what` says.
pub fn knowing<T>(what: u8, f: impl FnOnce() -> T) -> T {
    ending(what, f).0
}
/// Gives also what all documents carry at its end.
pub fn ending<T>(what: u8, f: impl FnOnce() -> T) -> (T, u8) {
    let (((t, _), joined), known) = during(|r| &r.known, what, || during(|r| &r.joined, !0, || during(|r| &r.lacks, None, f)));
    (t, known & joined)
}
pub fn joined() -> u8 {
    READING.with(|r| r.joined.get())
}
pub fn set_joined(what: u8) {
    READING.with(|r| r.joined.set(what));
}
/// Notes that documents of another pipeline come without this. The first that is missing counts.
pub fn lack(what: &'static str) {
    READING.with(|r| r.lacks.set(r.lacks.get().or(Some(what))));
}
/// Takes the note.
pub fn lacking() -> Option<&'static str> {
    READING.with(|r| r.lacks.take())
}
/// Gives also what the part it reads asks for.
pub fn asking<T>(f: impl FnOnce() -> Res<T>) -> Res<(T, u8)> {
    let (t, asked) = during(|r| &r.asked, 0, f);
    Ok((t?, asked))
}
pub fn ask(what: u8) {
    READING.with(|r| r.asked.set(r.asked.get() | what));
}

// ---- variables ----

pub fn set_roles(v: Option<Arc<V<'static>>>) {
    AROUND.with(|r| r.roles.replace(v));
}
pub fn roles() -> V<'static> {
    AROUND.with(|r| r.roles.borrow().as_ref().map_or(EMPTY_ARRAY, |r| V::clone(r)))
}
/// Variables, of which a command may have many thousands: where the last one of each name is.
struct Given {
    all: Vec<(String, Option<V<'static>>, Option<usize>)>,
    at: BTreeMap<String, usize>,
}
impl Given {
    const NONE: Given = Given { all: vec![], at: BTreeMap::new() };
    fn push(&mut self, name: &str, v: Option<V<'static>>) {
        let hides = self.at.insert(name.into(), self.all.len());
        self.all.push((name.into(), v, hides));
    }
    fn truncate(&mut self, n: usize) {
        for (name, _, hides) in self.all.drain(n.min(self.all.len())..).rev() {
            match hides {
                Some(i) => self.at.insert(name, i),
                None => self.at.remove(&name),
            };
        }
    }
}
/// Says which variables have values in the expressions read from now on.
pub fn set_given(names: Vec<String>) {
    let mut g = Given::NONE;
    names.iter().for_each(|n| g.push(n, None));
    AROUND.with(|r| r.given.replace(g));
}
/// The same for variables whose values are known, which take their place.
pub fn set_known(vars: &[(String, V<'static>)]) {
    let mut g = Given::NONE;
    vars.iter().for_each(|(n, v)| g.push(n, Some(v.clone())));
    AROUND.with(|r| r.given.replace(g));
}
/// One more of them.
pub fn add_known(name: &str, v: V<'static>) {
    AROUND.with(|r| r.given.borrow_mut().push(name, Some(v)));
}
/// Reads expressions that may use these variables too.
pub fn giving<'x, T>(names: impl IntoIterator<Item = &'x str>, f: impl FnOnce() -> T) -> T {
    let had = AROUND.with(|r| {
        let mut g = r.given.borrow_mut();
        let n = g.all.len();
        names.into_iter().for_each(|n| g.push(n, None));
        n
    });
    let _back = Finally(|| AROUND.with(|r| r.given.borrow_mut().truncate(had)));
    f()
}
/// Is this one of the caller's variables, and is its value known?
pub(super) fn given(name: &str) -> Option<Option<V<'static>>> {
    AROUND.with(|r| {
        let g = r.given.borrow();
        g.at.get(name).map(|&i| g.all[i].1.clone())
    })
}
/// A variable that an operator defines.
pub struct Named {
    pub name: String,
    /// Its value if that is known already. It stands for the variable then.
    pub value: Option<V<'static>>,
    pub used: bool,
}
/// The variables that one operator defines, and where each name is if they are many.
struct Scope(Vec<Named>, BTreeMap<String, usize>);
impl Scope {
    fn new(v: Vec<Named>) -> Scope {
        let at = if v.len() > 8 { v.iter().enumerate().map(|(i, n)| (n.name.clone(), i)).collect() } else { BTreeMap::new() };
        Scope(v, at)
    }
    fn find(&self, name: &str) -> Option<usize> {
        if self.1.is_empty() { self.0.iter().rposition(|n| n.name == name) } else { self.1.get(name).copied() }
    }
}
/// Reads an expression in which an operator defines these variables.
pub fn scoped<T>(names: Vec<String>, f: impl FnOnce() -> T) -> T {
    within(names.into_iter().map(|name| Named { name, value: None, used: false }).collect(), f).0
}
/// The same with what is known about the variables, and learned about them.
pub fn within<T>(vars: Vec<Named>, f: impl FnOnce() -> T) -> (T, Vec<Named>) {
    let depth = AROUND.with(|r| {
        let mut s = r.scopes.borrow_mut();
        s.push(Scope::new(vars));
        s.len()
    });
    let _back = Finally(|| AROUND.with(|r| r.scopes.borrow_mut().truncate(depth - 1)));
    let t = f();
    (t, AROUND.with(|r| r.scopes.borrow_mut().pop()).map_or_else(Vec::new, |s| s.0))
}
/// A path from a variable of the operators around, if there is one with this name.
pub(super) fn defined(name: &str, segs: &[Box<[u8]>]) -> Option<Ex> {
    AROUND.with(|r| {
        r.scopes.borrow_mut().iter_mut().rev().enumerate().find_map(|(up, v)| {
            let at = v.find(name)?;
            let v = &mut v.0;
            if let Some(x) = &v[at].value {
                return Some(Ex::Const(resolve_v(x.clone(), segs)));
            }
            v[at].used = true;
            Some(Ex::Var(up as u32, at as u32, segs.to_vec()))
        })
    })
}

/// Those of them that are not hidden by others with these names.
pub fn unhidden<'n>(vars: &[(String, V<'static>)], names: impl Iterator<Item = &'n str>) -> Vec<(String, V<'static>)> {
    let hidden: HashSet<&str> = names.collect();
    vars.iter().filter(|v| !hidden.contains(&v.0[..])).cloned().collect()
}

// ---- errors in constant parts ----

enum Fold {
    Off,
    /// Never of interest, see `ignored`.
    Ignore,
    Fine,
    Failed(Err),
}
/// Runs `f` with this in the place for errors, and gives also what is there at the end.
fn faults<T>(new: Fold, f: impl FnOnce() -> T) -> (T, Fold) {
    let mut was = AROUND.with(|r| r.fault.replace(new));
    // puts back what was there, in exchange for what is there now
    let mut back = Finally(|| AROUND.with(|r| std::mem::swap(&mut was, &mut r.fault.borrow_mut())));
    let t = f();
    (back.0)();
    std::mem::forget(back);
    (t, was)
}
pub(super) fn ignores() -> bool {
    AROUND.with(|r| matches!(*r.fault.borrow(), Fold::Ignore))
}
/// Reads something that may turn out not to matter: an error in a constant part comes along.
pub fn trying<T>(f: impl FnOnce() -> Res<T>) -> Res<(T, Option<Err>)> {
    if ignores() {
        return Ok((f()?, None));
    }
    let (t, found) = faults(Fold::Fine, f);
    Ok((t?, if let Fold::Failed(e) = found { Some(e) } else { None }))
}
/// Reads expressions, and gives an error in working out their constant parts if nothing else is wrong.
/// Inside another call of this it is that one's to give.
pub fn folding<T>(part: &str, f: impl FnOnce() -> Res<T>) -> Res<T> {
    if ignores() {
        return f();
    }
    let (t, found) = faults(Fold::Fine, f);
    let t = t?;
    let Fold::Failed(e) = found else { return Ok(t) };
    let e = if part.is_empty() { e } else { e.inside(part) };
    AROUND.with(|r| {
        let mut around = r.fault.borrow_mut();
        match *around {
            Fold::Off => return Err(e),
            Fold::Fine => *around = Fold::Failed(e),
            _ => {}
        }
        Ok(t)
    })
}
/// Notes an error in a constant part.
pub fn failed(e: Err) {
    AROUND.with(|r| {
        let mut f = r.fault.borrow_mut();
        if matches!(*f, Fold::Fine) {
            *f = Fold::Failed(e);
        }
    });
}
/// Reads expressions that may never be worked out, so that an error in a constant part does not matter yet.
pub fn ignored<T>(f: impl FnOnce() -> T) -> T {
    faults(Fold::Ignore, f).0
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A command that panics must not change how the next one on its thread is read.
    #[test]
    fn a_panic_leaves_nothing_behind() {
        let state = || {
            let (scopes, given) = AROUND.with(|r| (r.scopes.borrow().len(), r.given.borrow().all.len()));
            (is_apart(), is_early(), in_slots(), no_where().is_some(), known(), ignores(), stored() == Stored::No, scopes, given)
        };
        let before = state();
        let nested = || {
            apart(|| early(|| to_store(|| knowing(7, || with_where(None, || giving(["a"], || scoped(vec!["b".into()], || ignored(|| slotted(|on| {
                on(true);
                assert!(is_apart() && is_early() && in_slots() && ignores() && known() == 7 && given("a").is_some() && defined("b", &[]).is_some());
                panic!("on purpose")
            })))))))))
        };
        assert!(std::panic::catch_unwind(nested).is_err());
        assert!(state() == before);
    }
    #[test]
    fn the_outermost_reader_gives_the_first_error() {
        let fail = |code| {
            failed(Err { code, ..err::<()>(1, "x").unwrap_err() });
            Ok(())
        };
        assert_eq!(folding("", || folding("", || fail(1)).and_then(|_| fail(2))).unwrap_err().code, 1);
        assert_eq!(trying(|| fail(3)).unwrap().1.unwrap().code, 3);
        assert!(ignored(|| folding("", || fail(4))).is_ok() && folding("", || Ok(())).is_ok());
    }
}
