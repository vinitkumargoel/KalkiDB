//! Aggregation expressions: reading and evaluating them. What the operators do is in the files that `ops` lists.
use crate::bson::*;
use crate::err::*;
use crate::logic::Rel;
pub use crate::num::{add, multiply, subtract};
use crate::ops::{self, Call, List, Run, array};
use crate::query::key_str;
pub use crate::show::{dec_string, general, json, to_string};
use crate::work;
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub enum Ex {
    Const(V<'static>),
    /// A path from the document ($a.b), or from a variable the caller gives a value ($$v.a).
    Path(Option<String>, Vec<Box<[u8]>>),
    /// A path from a variable of an operator around this: how many operators up, and its position there.
    Var(u32, u32, Vec<Box<[u8]>>),
    /// A path from a value that is held in place of a field, see `held`: how many steps up, and its position there.
    Held(u32, u32, Vec<Box<[u8]>>),
    Now,
    /// $$CLUSTER_TIME in what the catalog holds, which is read once and used by many commands.
    ClusterTime,
    Obj(Vec<(Box<[u8]>, Ex)>),
    Arr(Vec<Ex>),
    And(Vec<Ex>),
    Or(Vec<Ex>),
    Compare(Rel, Box<[Ex; 2]>),
    Call(Box<Call>),
    /// Something that is known about a document but not in it.
    Meta(&'static str),
    Js(Box<crate::js_use::Call>),
}
/// Sort keys: path, descending. An empty path sorts whole values.
pub type SortSpec = Vec<(crate::query::Path, bool)>;

/// The values of the variables one operator defines, and those around it.
pub struct Scope<'a> {
    vars: &'a [V<'a>],
    up: Option<&'a Scope<'a>>,
}
impl<'a> Scope<'a> {
    pub fn new(vars: &'a [V<'a>], c: &Ctx<'a>) -> Scope<'a> {
        Scope { vars, up: c.vars }
    }
}
/// Values that stand for the fields of a document, computed one step after the other.
pub struct Held<'a> {
    pub v: &'a [V<'a>],
    pub up: Option<&'a Held<'a>>,
}
/// An item of an array: where its value begins, how long that is, and its type.
pub type Item = (u32, u32, u8);
/// The items of a document's arrays, while an expression that takes them one by one is worked out many times.
#[derive(Default)]
pub struct Places(RefCell<Vec<(*const [u8], Option<Rc<[Item]>>)>>);
impl Places {
    /// Known from the second time on, for once is no reason to look at all of them.
    fn of(&self, a: &[u8]) -> Option<Rc<[Item]>> {
        const MOST: usize = 8;
        let mut all = self.0.borrow_mut();
        let Some((_, items)) = all.iter_mut().find(|x| std::ptr::eq(x.0, a)) else {
            if all.len() < MOST {
                all.push((a, None));
            }
            return None;
        };
        let start = a.as_ptr() as usize;
        Some(items.get_or_insert_with(|| iter(a).map(|x| ((x.v.as_ptr() as usize - start) as u32, x.v.len() as u32, x.t)).collect()).clone())
    }
}
#[derive(Clone, Copy)]
pub struct Ctx<'a> {
    root: &'a [u8],
    vars: Option<&'a Scope<'a>>,
    given: &'a [(&'a str, V<'a>)],
    held: Option<&'a Held<'a>>,
    places: Option<&'a Places>,
}
impl<'a> Ctx<'a> {
    pub fn new(root: &'a [u8]) -> Ctx<'a> {
        Ctx { root, vars: None, given: &[], held: None, places: None }
    }
    /// For expressions that `Ex::hold` has changed.
    pub fn holding(h: &'a Held<'a>) -> Ctx<'a> {
        Ctx { held: Some(h), ..Ctx::new(EMPTY) }
    }
    pub fn held(&self) -> Option<&'a Held<'a>> {
        self.held
    }
    /// For an expression that is worked out for each item of an array.
    pub fn repeated(&self, p: &'a Places) -> Ctx<'a> {
        Ctx { places: self.places.or(Some(p)), ..*self }
    }
    /// Where the items of this array are, if it is one of the document's that was asked for before.
    pub fn places(&self, v: &V) -> Option<Rc<[Item]>> {
        let Bytes::Borrowed(b) = v.b else { return None };
        // nothing else is sure to stay where it is
        self.places.filter(|_| self.root.as_ptr_range().contains(&b.as_ptr()))?.of(b)
    }
    pub fn with(&self, s: &'a Scope<'a>) -> Ctx<'a> {
        Ctx { vars: Some(s), ..*self }
    }
}

thread_local! {
    static NOW: Cell<i64> = const { Cell::new(0) };
    static RND: Cell<u64> = const { Cell::new(0) };
    /// Is this for $redact, where $$ROOT is another document than $$CURRENT, and which has variables of its own?
    static APART: Cell<bool> = const { Cell::new(false) };
    /// Are the values of a command's own variables being read?
    static EARLY: Cell<bool> = const { Cell::new(false) };
    /// The time of the replica set when the command began; 0 on a single server.
    static CLUSTER: Cell<u64> = const { Cell::new(0) };
    /// Is it an expression for the catalog that is being read?
    static STORED: Cell<Stored> = const { Cell::new(Stored::No) };
    /// The roles of the user whose command runs.
    static ROLES: RefCell<Option<Arc<V<'static>>>> = const { RefCell::new(None) };
    /// Names of the variables the caller will give values.
    static GIVEN: RefCell<Vec<(String, Option<V<'static>>)>> = const { RefCell::new(vec![]) };
    /// The variables of the operators around the expression being read.
    static SCOPES: RefCell<Vec<Vec<Named>>> = const { RefCell::new(vec![]) };
    /// The first error in working out a constant part, which counts only once everything is read.
    static FAULT: RefCell<Fold> = const { RefCell::new(Fold::Off) };
}
/// A variable that an operator defines.
pub struct Named {
    pub name: String,
    /// Its value if that is known already. It stands for the variable then.
    pub value: Option<V<'static>>,
    pub used: bool,
}
enum Fold {
    Off,
    /// Never of interest, see `ignored`.
    Ignore,
    Fine,
    Failed(Err),
}
#[derive(Clone, Copy, PartialEq)]
enum Stored {
    No,
    /// A client gives it.
    Given,
    /// The catalog has it. It was checked when it came there, and nothing in it may keep the server from starting.
    Read,
}
/// Reads expressions that stay in the catalog.
pub fn to_store<T>(f: impl FnOnce() -> T) -> T {
    storing(if STORED.get() == Stored::Read { Stored::Read } else { Stored::Given }, f)
}
/// Reads expressions that the catalog holds.
pub fn from_store<T>(f: impl FnOnce() -> T) -> T {
    storing(Stored::Read, f)
}
/// Is what the catalog holds being read? What a command refuses must not be refused here: other commands may have led to it.
pub fn stored() -> bool {
    STORED.get() == Stored::Read
}
fn storing<T>(s: Stored, f: impl FnOnce() -> T) -> T {
    let was = STORED.replace(s);
    let t = f();
    STORED.set(was);
    t
}
/// Parses expressions for `run_within`.
pub fn apart<T>(f: impl FnOnce() -> T) -> T {
    let was = APART.replace(true);
    let t = f();
    APART.set(was);
    t
}
/// Fixes $$CLUSTER_TIME for the command that is starting.
pub fn set_cluster_time(ts: u64) {
    CLUSTER.set(ts);
}
/// That time, for another thread that works for the command.
pub fn cluster_time() -> u64 {
    CLUSTER.get()
}
pub fn set_roles(v: Option<Arc<V<'static>>>) {
    ROLES.set(v);
}
/// Says which variables have values in the expressions read from now on.
pub fn set_given(names: Vec<String>) {
    GIVEN.set(names.into_iter().map(|n| (n, None)).collect());
}
/// The same for variables whose values are known, which take their place.
pub fn set_known(vars: &[(String, V<'static>)]) {
    GIVEN.set(vars.iter().map(|(n, v)| (n.clone(), Some(v.clone()))).collect());
}
/// Reads expressions that may use these variables too.
pub fn giving<'x, T>(names: impl IntoIterator<Item = &'x str>, f: impl FnOnce() -> T) -> T {
    let had = GIVEN.with_borrow_mut(|g| {
        let n = g.len();
        g.extend(names.into_iter().map(|n| (n.to_string(), None)));
        n
    });
    let t = f();
    GIVEN.with_borrow_mut(|g| g.truncate(had));
    t
}
/// Reads an expression in which an operator defines these variables.
pub fn scoped<T>(names: Vec<String>, f: impl FnOnce() -> T) -> T {
    within(names.into_iter().map(|name| Named { name, value: None, used: false }).collect(), f).0
}
/// The same with what is known about the variables, and learned about them.
pub fn within<T>(vars: Vec<Named>, f: impl FnOnce() -> T) -> (T, Vec<Named>) {
    SCOPES.with_borrow_mut(|s| s.push(vars));
    let t = f();
    (t, SCOPES.with_borrow_mut(|s| s.pop()).unwrap_or_default())
}
/// Reads something that may turn out not to matter: an error in a constant part comes along.
pub fn trying<T>(f: impl FnOnce() -> Res<T>) -> Res<(T, Option<Err>)> {
    if FAULT.with_borrow(|f| matches!(f, Fold::Ignore)) {
        return Ok((f()?, None));
    }
    let was = FAULT.replace(Fold::Fine);
    let t = f();
    let found = FAULT.replace(was);
    Ok((t?, if let Fold::Failed(e) = found { Some(e) } else { None }))
}
/// Reads expressions, and gives an error in working out their constant parts if nothing else is wrong.
/// Inside another call of this it is that one's to give.
pub fn folding<T>(part: &str, f: impl FnOnce() -> Res<T>) -> Res<T> {
    if FAULT.with_borrow(|f| matches!(f, Fold::Ignore)) {
        return f();
    }
    let was = FAULT.replace(Fold::Fine);
    let t = f();
    match (FAULT.replace(was), t) {
        (Fold::Failed(e), Ok(t)) => {
            let e = if part.is_empty() { e } else { e.inside(part) };
            FAULT.with_borrow_mut(|f| match f {
                Fold::Off => Err(e),
                Fold::Fine => {
                    *f = Fold::Failed(e);
                    Ok(t)
                }
                _ => Ok(t),
            })
        }
        (_, t) => t,
    }
}
/// Notes an error in a constant part.
pub fn failed(e: Err) {
    FAULT.with_borrow_mut(|f| {
        if matches!(f, Fold::Fine) {
            *f = Fold::Failed(e);
        }
    });
}
/// Reads expressions that may never be worked out, so that an error in a constant part does not matter yet.
pub fn ignored<T>(f: impl FnOnce() -> T) -> T {
    let was = FAULT.replace(Fold::Ignore);
    let t = f();
    FAULT.set(was);
    t
}
/// Fixes $$NOW for the command that is starting.
pub fn set_now(ms: i64) {
    NOW.set(ms);
}
/// The bytes of a timestamp for this moment, each one later than the last.
pub fn stamp() -> [u8; 8] {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let new = |last: u64| (last + 1).max((now() as u64 / 1000) << 32 | 1);
    let order = std::sync::atomic::Ordering::Relaxed;
    let mut last = LAST.load(order);
    while let Err(l) = LAST.compare_exchange_weak(last, new(last), order, order) {
        last = l;
    }
    new(last).to_le_bytes()
}
pub fn now() -> i64 {
    NOW.get()
}
pub fn random_u64() -> u64 {
    work::chance();
    let mut x = RND.get();
    if x == 0 {
        // SAFETY: fills our own 8 bytes.
        unsafe { libc::getrandom((&raw mut x).cast(), 8, 0) };
        x |= 1;
    }
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    RND.set(x);
    x.wrapping_mul(0x2545F4914F6CDD1D)
}
pub fn random() -> f64 {
    (random_u64() >> 11) as f64 / (1u64 << 53) as f64
}
pub fn truthy(e: &El) -> bool {
    e.truthy()
}

// ---- reading ----

/// Is this a name with a dollar that cannot be in a path? The fields of a DBRef can.
pub fn bad_dollar(s: &str) -> bool {
    s.starts_with('$') && !matches!(s, "$id" | "$ref" | "$db")
}
pub fn path_segs(p: &str) -> Res<Vec<Box<[u8]>>> {
    const HINT: &str = "Consider using $getField or $setField for a field path with '.' or '$'. :: caused by ::";
    if p.is_empty() {
        return err(40352, "FieldPath cannot be constructed with empty string");
    }
    if p.ends_with('.') {
        return err(40353, "FieldPath must not end with a '.'.");
    }
    let v = p.split('.').map(|s| {
        if s.is_empty() {
            return err(15998, format!("{HINT} FieldPath field names may not be empty strings."));
        }
        if bad_dollar(s) {
            return err(16410, format!("{HINT} FieldPath field names may not start with '$', given '{s}'."));
        }
        if s.contains('\0') {
            return err(16411, format!("{HINT} FieldPath field names may not contain '{s}'."));
        }
        Ok(s.as_bytes().into())
    });
    let v = v.collect::<Res<Vec<_>>>()?;
    if v.len() >= MAX_PATH { err(15, "FieldPath is too long") } else { Ok(v) }
}
const MAX_PATH: usize = 200;
/// Checks a name for a variable that a user defines.
pub fn var_name(s: &str) -> Res<&str> {
    if s != "CURRENT" && s.starts_with(|c: char| c.is_ascii() && !c.is_ascii_lowercase()) {
        return err(PARSE, format!("'{s}' starts with an invalid character for a user variable name"));
    }
    var_rest(s)
}
fn var_rest(s: &str) -> Res<&str> {
    if s.is_empty() {
        return err(PARSE, "empty variable names are not allowed");
    }
    if let Some(c) = s.chars().find(|c| c.is_ascii() && !c.is_ascii_alphanumeric() && *c != '_') {
        return err(PARSE, format!("'{s}' contains an invalid character for a variable name: '{c}'"));
    }
    Ok(s)
}
/// A path from a variable of the operators around, if there is one with this name.
fn place(name: &str, segs: &[Box<[u8]>]) -> Option<Ex> {
    SCOPES.with_borrow_mut(|s| {
        s.iter_mut().rev().enumerate().find_map(|(up, v)| {
            let at = v.iter().rposition(|n| n.name == name)?;
            if let Some(x) = &v[at].value {
                return Some(Ex::Const(resolve_v(x.clone(), segs)));
            }
            v[at].used = true;
            Some(Ex::Var(up as u32, at as u32, segs.to_vec()))
        })
    })
}
/// Reads the values of a command's variables, for which the variables of the system aren't there yet.
pub fn early<T>(f: impl FnOnce() -> T) -> T {
    let was = EARLY.replace(true);
    let t = f();
    EARLY.set(was);
    t
}
/// Where a path starts that names no variable: in a `CURRENT` around it, or in the document.
fn current(segs: Vec<Box<[u8]>>) -> Ex {
    if let Some(x) = place("CURRENT", &segs) {
        return x;
    }
    match GIVEN.with_borrow(|g| g.iter().rfind(|n| n.0 == "CURRENT").map(|n| n.1.clone())) {
        Some(Some(v)) => Ex::Const(resolve_v(v, &segs)),
        Some(None) => Ex::Path(Some("CURRENT".into()), segs),
        None => Ex::Path(None, segs),
    }
}
fn variable(s: &str) -> Res<Ex> {
    let (name, rest) = s.split_once('.').map_or((s, None), |(a, b)| (a, Some(b)));
    if name.starts_with(|c: char| c.is_ascii() && !c.is_ascii_alphabetic()) {
        return err(PARSE, format!("'{name}' starts with an invalid character for a user variable name"));
    }
    var_rest(name)?;
    let segs = match rest {
        None => vec![],
        Some("") => return err(40353, "FieldPath must not end with a '.'."),
        Some(r) => path_segs(r)?,
    };
    if let Some(x) = place(name, &segs) {
        return Ok(x);
    }
    let apart = APART.get();
    Ok(match name {
        "ROOT" if apart => Ex::Path(Some(name.into()), segs),
        "ROOT" => Ex::Path(None, segs),
        "CURRENT" => current(segs),
        "NOW" | "CLUSTER_TIME" | "USER_ROLES" if EARLY.get() => return err(51144, format!("Builtin variable '$${name}' is not available")),
        "NOW" if segs.is_empty() => Ex::Now,
        "NOW" | "REMOVE" => Ex::Const(V::missing()),
        "CLUSTER_TIME" if segs.is_empty() && (STORED.get() == Stored::Read || STORED.get() == Stored::Given && CLUSTER.get() > 0) => Ex::ClusterTime,
        "CLUSTER_TIME" if CLUSTER.get() > 0 || STORED.get() == Stored::Read => Ex::Const(resolve_v(V::new(TS, &CLUSTER.get().to_le_bytes()), &segs)),
        "CLUSTER_TIME" => return err(10071200, "system variable $$CLUSTER_TIME is not available in standalone mode"),
        "USER_ROLES" => Ex::Const(resolve_v(ROLES.with_borrow(|r| r.as_ref().map_or(ops::EMPTY_ARRAY, |r| V::clone(r))), &segs)),
        "JS_SCOPE" | "IS_MR" => Ex::Meta(if name == "IS_MR" { "$$IS_MR" } else { "$$JS_SCOPE" }),
        "SEARCH_META" => return err(6347902, "Can't access $$SEARCH_META without a $search stage earlier in the pipeline"),
        "DESCEND" | "PRUNE" | "KEEP" if apart => Ex::Const(resolve_v(V::str(&name.to_lowercase()), &segs)),
        _ => match GIVEN.with_borrow(|g| g.iter().rfind(|n| n.0 == name).map(|n| n.1.clone())) {
            Some(Some(v)) => Ex::Const(resolve_v(v, &segs)),
            Some(None) => Ex::Path(Some(name.into()), segs),
            None => return err(17276, format!("Use of undefined variable: {name}")),
        },
    })
}
pub fn parse(e: &El) -> Res<Ex> {
    match e.t {
        STR => {
            let s = key_str(e.str_bytes())?;
            if let Some(v) = s.strip_prefix("$$") {
                return variable(v);
            }
            match s.strip_prefix('$') {
                Some("") => err(16872, "'$' by itself is not a valid FieldPath"),
                Some(p) => {
                    let segs = path_segs(p)?;
                    Ok(current(segs))
                }
                None => Ok(Ex::Const(V::new(e.t, e.v))),
            }
        }
        ARRAY => {
            let v = iter(e.v).map(|x| parse(&x)).collect::<Res<Vec<_>>>()?;
            // taken as it is only if the parts mean themselves: {$literal: ..} does not
            if v.iter().zip(iter(e.v)).all(|(x, e)| x.constant().is_some_and(|c| c.t == e.t && c.v == e.v)) {
                return Ok(Ex::Const(V::new(e.t, e.v)));
            }
            let fixed = v.iter().all(|x| matches!(x, Ex::Const(_)));
            Ok(if fixed { Ex::Arr(v).settled() } else { Ex::Arr(v) })
        }
        DOC => {
            let mut it = iter(e.v);
            let Some(first) = it.next() else { return Ok(Ex::Const(V::new(DOC, EMPTY))) };
            if !first.key.starts_with(b"$") {
                return object(e);
            }
            if it.next().is_some() {
                return err(15983, format!("An object representing an expression must have exactly one field: {}", json(e)));
            }
            let name = key_str(first.key)?;
            if work::strict() && UNSTABLE.contains(&name) {
                work::stable(name)?;
            }
            match ops::find(name) {
                Some(op) => op.parse(&first),
                None => err(168, format!("Unrecognized expression '{name}'")),
            }
        }
        _ => constant(e),
    }
}
/// The operators that are not in MongoDB's stable API.
const UNSTABLE: &[&str] = &["$bottom", "$bottomN", "$createObjectId", "$createUUID", "$currentDate", "$sigmoid", "$similarityCosine", "$similarityDotProduct", "$similarityEuclidean", "$subtype", "$top", "$topN"];
/// A value as it is.
pub fn constant(e: &El) -> Res<Ex> {
    fn check(e: &El) -> Res<()> {
        match e.t {
            DOC | ARRAY => iter(e.v).try_for_each(|x| check(&x)),
            BIN if e.v[4] == 7 => err(PARSE, "BSONColumn (BinData subtype 7) is not allowed as an expression literal"),
            // old UUIDs and hashes have one length
            BIN if matches!(e.v[4], 3 | 5) && e.v.len() != 21 => err(PARSE, format!("BinData subtype {} requires exactly 16 bytes as an expression literal", e.v[4])),
            _ => Ok(()),
        }
    }
    check(e)?;
    Ok(Ex::Const(V::new(e.t, e.v)))
}
fn object(e: &El) -> Res<Ex> {
    let mut o: Vec<(Box<[u8]>, Ex)> = vec![];
    let mut many = HashSet::new(); // the names, once there are more than a few
    for x in iter(e.v) {
        work::spend(4)?;
        let k = key_str(x.key)?;
        if k.contains('.') {
            return err(16412, format!("Consider using $getField or $setField for a field path with '.' or '$'. :: caused by :: FieldPath field names may not contain '.', given '{k}'."));
        }
        if k.is_empty() {
            return err(15998, "Consider using $getField or $setField for a field path with '.' or '$'. :: caused by :: FieldPath field names may not be empty strings.");
        }
        path_segs(k)?;
        if o.len() == 16 {
            many.extend(iter(e.v).take(16).map(|x| x.key));
        }
        if if o.len() < 16 { o.iter().any(|(n, _)| **n == *x.key) } else { !many.insert(x.key) } {
            return err(16406, format!("duplicate field name specified in object literal: {}", json(e)));
        }
        o.push((x.key.into(), parse(&x)?));
    }
    let fixed = o.iter().all(|x| matches!(x.1, Ex::Const(_)));
    Ok(if fixed { Ex::Obj(o).settled() } else { Ex::Obj(o) })
}
pub fn parse_sort(e: &El) -> Res<SortSpec> {
    let dir = |x: &El| match x.as_i64() {
        Some(1) => Ok(false),
        Some(-1) => Ok(true),
        _ => bad("$sort key ordering must be 1 (for ascending) or -1 (for descending)"),
    };
    if e.t != DOC {
        return Ok(vec![(crate::query::Path { s: String::new(), segs: vec![] }, dir(e)?)]);
    }
    iter(e.v).map(|x| Ok((crate::query::Path::new(key_str(x.key)?), dir(&x)?))).collect()
}
/// Resolves a path the way expressions do: arrays map over their documents, but not over arrays in them.
fn resolve<'a>(e: El<'a>, segs: &[Box<[u8]>]) -> V<'a> {
    let Some((s, rest)) = segs.split_first() else { return V::of(e) };
    match e.t {
        DOC => get(e.v, s).map_or(V::missing(), |x| resolve(x, rest)),
        ARRAY => {
            let mut o = List::new(e.v.len() / 2);
            for v in iter(e.v).filter(|x| x.t == DOC).map(|x| resolve(x, segs)).filter(|v| v.t != MISSING) {
                o.push(v.t, &v.b);
            }
            o.done()
        }
        _ => V::missing(),
    }
}
fn resolve_v<'a>(v: V<'a>, segs: &[Box<[u8]>]) -> V<'a> {
    match v.b {
        _ if segs.is_empty() => v,
        Bytes::Borrowed(b) => resolve(El { t: v.t, key: b"", v: b }, segs),
        _ => resolve(v.el(), segs).owned(),
    }
}

/// b's fields over a's, keeping a's order.
pub fn merge(a: &[u8], b: &[u8]) -> Vec<u8> {
    use std::collections::HashMap;
    let mut o = Vec::with_capacity(a.len() + b.len());
    let d = o.begin();
    // looking up every field from the start is only fast in small documents
    let table = |d| -> Option<HashMap<&[u8], El>> {
        let big = iter(a).nth(32).is_some() && iter(b).nth(8).is_some();
        big.then(|| {
            let mut m = HashMap::new();
            iter(d).for_each(|x| {
                m.entry(x.key).or_insert(x);
            });
            m
        })
    };
    let (ta, tb) = (table(a), table(b));
    for x in iter(a) {
        let y = tb.as_ref().map_or_else(|| get(b, x.key), |t| t.get(x.key).copied()).unwrap_or(x);
        o.raw(y.t, x.key, y.v);
    }
    for y in iter(b) {
        if ta.as_ref().map_or_else(|| get(a, y.key).is_none(), |t| !t.contains_key(y.key)) {
            o.el(&y);
        }
    }
    o.end(d);
    o
}

thread_local! {
    /// The bytes of the constants that a command has worked out so far, and which command that is.
    static SETTLED: std::cell::Cell<(u64, usize)> = const { std::cell::Cell::new((0, 0)) };
}
impl Ex {
    pub fn constant(&self) -> Option<El<'_>> {
        if let Ex::Const(v) = self { Some(v.el()) } else { None }
    }
    /// Works out an expression that needs no document. If that fails it stays as it is, to fail for each document.
    pub fn settled(self) -> Ex {
        // values that take little to write down can be large: only so much is worked out before a command begins
        const MANY: usize = 64 << 20;
        let now = crate::work::serial();
        let (cmd, sum) = SETTLED.get();
        let sum = if cmd == now { sum } else { 0 };
        if sum > MANY {
            return self;
        }
        match self.run(EMPTY) {
            Ok(v) => {
                SETTLED.set((now, sum + v.b.len()));
                Ex::Const(v)
            }
            Err(e) => {
                failed(e);
                self
            }
        }
    }
    pub fn eval<'a>(&'a self, c: &Ctx<'a>) -> Res<V<'a>> {
        Ok(match self {
            Ex::Const(v) => V { t: v.t, b: Bytes::Borrowed(&v.b) },
            Ex::Call(f) => return f.eval(c),
            Ex::Path(_, segs) | Ex::Var(_, _, segs) | Ex::Held(_, _, segs) => resolve(self.base(c)?, segs),
            _ => return self.build(c),
        })
    }
    /// The value that a path starts from.
    #[inline]
    fn base<'a>(&'a self, c: &Ctx<'a>) -> Res<El<'a>> {
        match self {
            Ex::Path(None, _) => Ok(El { t: DOC, key: b"", v: c.root }),
            Ex::Var(up, at, _) => {
                let mut s = c.vars;
                for _ in 0..*up {
                    s = s.and_then(|s| s.up);
                }
                match s.and_then(|s| s.vars.get(*at as usize)) {
                    Some(v) => Ok(v.el()),
                    None => err(17276, "Use of undefined variable"),
                }
            }
            Ex::Held(up, at, _) => {
                let mut h = c.held;
                for _ in 0..*up {
                    h = h.and_then(|h| h.up);
                }
                Ok(h.and_then(|h| h.v.get(*at as usize)).map_or(El::MISSING, |v| v.el()))
            }
            Ex::Path(Some(name), _) => match c.given.iter().rev().find(|v| v.0 == name) {
                Some((_, v)) => Ok(v.el()),
                None => err(17276, format!("Use of undefined variable: {name}")),
            },
            _ => Ok(El::MISSING),
        }
    }
    /// The value for a look only: where it is if it exists already, otherwise in `hold`.
    #[inline]
    pub fn seen<'a, 't>(&'a self, c: &Ctx<'a>, hold: &'t mut V<'a>) -> Res<El<'t>> {
        match self {
            Ex::Const(v) => return Ok(v.el()),
            Ex::Path(_, segs) | Ex::Var(_, _, segs) | Ex::Held(_, _, segs) => {
                let mut e = self.base(c)?;
                let mut left = &segs[..];
                while let Some((s, rest)) = left.split_first().filter(|_| e.t != ARRAY) {
                    e = if e.t == DOC { get(e.v, s).unwrap_or(El::MISSING) } else { El::MISSING };
                    left = rest;
                }
                if left.is_empty() {
                    return Ok(e);
                }
                *hold = resolve(e, left);
            }
            _ => *hold = self.eval(c)?,
        }
        Ok(hold.el())
    }
    /// Is it only made of what never fails, whatever the document?
    pub fn sure(&self) -> bool {
        match self {
            Ex::Const(_) | Ex::Path(None, _) => true,
            Ex::And(v) | Ex::Or(v) => v.iter().all(Ex::sure),
            Ex::Compare(_, a) => a.iter().all(Ex::sure),
            _ => false,
        }
    }
    /// Is the value true?
    pub fn test<'a>(&'a self, c: &Ctx<'a>) -> Res<bool> {
        match self {
            Ex::Compare(r, a) => Ok(r.holds(self.order(a, c)?)),
            Ex::And(v) => {
                for x in v {
                    if !x.test(c)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Ex::Or(v) => {
                for x in v {
                    if x.test(c)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            x => Ok(x.seen(c, &mut V::missing())?.truthy()),
        }
    }
    #[inline]
    fn order<'a>(&'a self, a: &'a [Ex; 2], c: &Ctx<'a>) -> Res<Ordering> {
        let (mut x, mut y) = (V::missing(), V::missing());
        Ok(a[0].seen(c, &mut x)?.cmp(&a[1].seen(c, &mut y)?))
    }
    /// The kinds that make a new value.
    fn build<'a>(&'a self, c: &Ctx<'a>) -> Res<V<'a>> {
        Ok(match self {
            Ex::Compare(Rel::Cmp, a) => V::i32(self.order(a, c)? as i32),
            Ex::Compare(..) | Ex::And(_) | Ex::Or(_) => V::bool(self.test(c)?),
            Ex::Now => V::date(now()),
            Ex::ClusterTime => V::own(TS, CLUSTER.get().to_le_bytes().to_vec()),
            Ex::Meta(name) => crate::meta::value(name)?,
            Ex::Js(f) => f.eval(c)?,
            Ex::Obj(f) => {
                let mut o = Vec::new();
                let d = o.begin();
                for (k, x) in f {
                    x.put(c, k, &mut o)?;
                }
                o.end(d);
                V::own(DOC, o)
            }
            Ex::Arr(v) => array(ops::values(v, c)?)?,
            _ => return self.eval(c),
        })
    }
    /// Writes the value as a field, unless there is none.
    pub fn put<'a>(&'a self, c: &Ctx<'a>, key: &[u8], o: &mut Vec<u8>) -> Res<()> {
        if let Ex::Obj(f) = self {
            let d = o.begin_el(DOC, key);
            for (k, x) in f {
                x.put(c, k, o)?;
            }
            o.end(d);
            return Ok(());
        }
        if let Ex::Call(f) = self
            && let Run::Text(w) = f.op.run
        {
            let head = o.len();
            let at = o.begin_el(STR, key);
            if f.write(w, c, o)? {
                ops::end_text(at, o);
                return work::room(o.len());
            }
            o.truncate(head);
            o.raw(NULL, key, &[]);
            return Ok(());
        }
        let v = self.eval(c)?;
        if v.t != MISSING {
            work::room(o.len() + v.b.len())?;
            o.raw(v.t, key, &v.b);
        }
        Ok(())
    }
    /// Evaluates against a document.
    pub fn run(&self, doc: &[u8]) -> Res<V<'static>> {
        Ok(self.eval(&Ctx::new(doc))?.owned())
    }
    /// Runs on a document inside another one, which is $$ROOT.
    pub fn run_within(&self, doc: &[u8], root: &[u8]) -> Res<V<'static>> {
        self.run_with(doc, &[("ROOT", V::of(El { t: DOC, key: b"", v: root }))])
    }
    /// Runs with variables that have these values.
    pub fn run_with(&self, doc: &[u8], vars: &[(&str, V)]) -> Res<V<'static>> {
        Ok(self.eval(&Ctx { given: vars, ..Ctx::new(doc) })?.owned())
    }
    pub fn parts(&self) -> Vec<&Ex> {
        match self {
            Ex::Const(_) | Ex::Path(..) | Ex::Var(..) | Ex::Held(..) | Ex::Now | Ex::ClusterTime | Ex::Meta(_) => vec![],
            Ex::Obj(f) => f.iter().map(|x| &x.1).collect(),
            Ex::Arr(v) | Ex::And(v) | Ex::Or(v) => v.iter().collect(),
            Ex::Compare(_, a) => a.iter().collect(),
            Ex::Call(f) => f.args.iter().collect(),
            Ex::Js(f) => f.args().into_iter().flatten().collect(),
        }
    }
    /// Is there JavaScript in it?
    pub fn scripts(&self) -> bool {
        matches!(self, Ex::Js(_)) || self.parts().into_iter().any(Ex::scripts)
    }
    /// Replaces variables with fixed values, before a sub-pipeline runs.
    pub fn bind(&mut self, vars: &[(String, V<'static>)]) {
        let each = |v: &mut [Ex]| v.iter_mut().for_each(|x| x.bind(vars));
        match self {
            Ex::Path(Some(n), segs) => {
                if let Some((_, v)) = vars.iter().rev().find(|v| v.0 == *n) {
                    *self = Ex::Const(resolve_v(v.clone(), segs));
                }
            }
            Ex::Const(_) | Ex::Path(..) | Ex::Var(..) | Ex::Held(..) | Ex::Now | Ex::ClusterTime | Ex::Meta(_) => {}
            Ex::Obj(f) => f.iter_mut().for_each(|x| x.1.bind(vars)),
            Ex::Arr(v) | Ex::And(v) | Ex::Or(v) => each(v),
            Ex::Compare(_, a) => each(&mut a[..]),
            Ex::Call(f) => each(&mut f.args),
            Ex::Js(f) => f.bind(vars),
        }
    }
    /// Reads held values in place of the document's fields. `at` tells how many steps up a field is, and its position there.
    /// None if it reads anything else of the document.
    pub fn hold(&mut self, at: &mut dyn FnMut(&[u8]) -> Option<(usize, usize)>) -> Option<()> {
        let mut each = |v: &mut [Ex]| v.iter_mut().try_for_each(|x| x.hold(at));
        match self {
            Ex::Path(None, segs) => {
                let (up, i) = at(segs.first()?)?;
                *self = Ex::Held(up as u32, i as u32, segs.split_off(1));
                Some(())
            }
            Ex::Const(_) | Ex::Var(..) | Ex::Now | Ex::ClusterTime => Some(()),
            Ex::Path(..) | Ex::Held(..) | Ex::Meta(_) | Ex::Js(_) => None,
            Ex::Obj(f) => f.iter_mut().try_for_each(|x| x.1.hold(at)),
            Ex::Arr(v) | Ex::And(v) | Ex::Or(v) => each(v),
            Ex::Compare(_, a) => each(&mut a[..]),
            Ex::Call(f) => each(&mut f.args),
        }
    }
    /// The same with other names for the fields it reads; None if one of them has none.
    pub fn renamed(&self, f: &dyn Fn(&str) -> Option<String>) -> Option<Ex> {
        let each = |v: &[Ex]| v.iter().map(|x| x.renamed(f)).collect::<Option<Vec<_>>>();
        Some(match self {
            Ex::Path(None, p) => Ex::Path(None, f(&p.iter().map(|x| String::from_utf8_lossy(x)).collect::<Vec<_>>().join("."))?.split('.').map(|s| s.as_bytes().into()).collect()),
            Ex::Const(_) | Ex::Path(..) | Ex::Var(..) | Ex::Now | Ex::ClusterTime => self.clone(),
            Ex::Held(..) | Ex::Meta(_) | Ex::Js(_) => return None,
            Ex::Obj(v) => Ex::Obj(v.iter().map(|(k, x)| Some((k.clone(), x.renamed(f)?))).collect::<Option<_>>()?),
            Ex::Arr(v) => Ex::Arr(each(v)?),
            Ex::And(v) => Ex::And(each(v)?),
            Ex::Or(v) => Ex::Or(each(v)?),
            Ex::Compare(r, a) => Ex::Compare(*r, Box::new([a[0].renamed(f)?, a[1].renamed(f)?])),
            Ex::Call(c) => {
                let mut c = c.clone();
                c.args = each(&c.args)?;
                Ex::Call(c)
            }
        })
    }
    /// Can it never fail, whatever is in the document, nor give anything that is nested as deep as that?
    pub fn safe(&self) -> bool {
        match self {
            Ex::Path(None, p) if p.is_empty() => return false,
            Ex::Const(_) | Ex::Path(None, _) | Ex::Compare(..) | Ex::And(_) | Ex::Or(_) => {}
            Ex::Call(f) if matches!(f.name(), "$not" | "$cond" | "$ifNull" | "$type" | "$isArray") => {}
            _ => return false,
        }
        self.parts().into_iter().all(Ex::safe)
    }
    /// Fields of the document this reads; None when it needs the whole document.
    pub fn deps(&self, out: &mut Vec<String>) -> bool {
        match self {
            Ex::Path(None, s) if s.is_empty() => false,
            Ex::Path(None, s) => {
                out.push(s.iter().map(|x| String::from_utf8_lossy(x)).collect::<Vec<_>>().join("."));
                true
            }
            Ex::Held(..) | Ex::Meta(_) => false,
            Ex::Js(f) => f.deps(out),
            x => x.parts().into_iter().all(|x| x.deps(out)),
        }
    }
}
