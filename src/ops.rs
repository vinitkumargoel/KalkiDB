//! What an expression operator is: how its arguments are written and what it does with them.
use crate::bson::*;
use crate::err::*;
use crate::expr::{Ctx, Ex, parse};
use crate::query::key_str;
use crate::slots;
use crate::work;
use std::any::Any;
use std::sync::{Arc, OnceLock};

/// An operator. Names are looked up once, when an expression is read; from then on this is all that is needed.
pub struct Op {
    pub name: &'static str,
    pub read: Read,
    pub run: Run,
    /// Does it always give the same for the same arguments? Then constant ones are worked out in advance.
    pub pure: bool,
}
pub enum Read {
    /// A list of at least and at most so many arguments. A single one may stand without the list.
    List(usize, usize),
    /// Any other way.
    Own(fn(&'static Op, &El) -> Res<Ex>),
}
pub enum Run {
    /// Takes the values of all arguments.
    Values(for<'a> fn(&Call, &mut [V<'a>]) -> Res<V<'a>>),
    /// Works out itself which arguments it needs, and with which variables.
    Lazy(for<'a> fn(&'a Call, &Ctx<'a>) -> Res<V<'a>>),
    /// Writes the bytes of a text where they are needed, so that operators inside each other share one buffer.
    /// False: the value is null, and what was written does not count.
    Text(Text),
}
/// Any number of arguments.
pub const MANY: usize = usize::MAX;

type Values = for<'a> fn(&Call, &mut [V<'a>]) -> Res<V<'a>>;
type Text = for<'a> fn(&'a Call, &Ctx<'a>, &mut Vec<u8>) -> Res<bool>;
type Lazy = for<'a> fn(&'a Call, &Ctx<'a>) -> Res<V<'a>>;
impl Op {
    pub const fn list(name: &'static str, min: usize, max: usize, run: Values) -> Op {
        Op { name, read: Read::List(min, max), run: Run::Values(run), pure: true }
    }
    pub const fn own(name: &'static str, read: fn(&'static Op, &El) -> Res<Ex>, run: Values) -> Op {
        Op { name, read: Read::Own(read), run: Run::Values(run), pure: true }
    }
    pub const fn lazy(name: &'static str, read: fn(&'static Op, &El) -> Res<Ex>, run: Lazy) -> Op {
        Op { name, read: Read::Own(read), run: Run::Lazy(run), pure: true }
    }
    pub const fn text(name: &'static str, read: Read, run: Text) -> Op {
        Op { name, read, run: Run::Text(run), pure: true }
    }
    /// The same operator, which gives something else each time.
    pub const fn impure(self) -> Op {
        Op { name: self.name, read: self.read, run: self.run, pure: false }
    }
    pub fn parse(&'static self, e: &El) -> Res<Ex> {
        match self.read {
            Read::List(min, max) => Ok(Call::new(self, list(self.name, e, min, max)?).fold()),
            Read::Own(f) => f(self, e),
        }
    }
}

fn tables() -> [&'static [Op]; 6] {
    [crate::logic::OPS, crate::each::OPS, crate::string::OPS, crate::pattern::OPS, crate::digest::OPS, crate::old::OPS]
}
pub fn find(name: &str) -> Option<&'static Op> {
    tables().into_iter().flatten().find(|o| o.name == name)
}

/// An operator with its arguments.
pub struct Call {
    pub op: &'static Op,
    pub args: Vec<Ex>,
    /// Which arguments with names were given, by position. The others are there as a missing value.
    given: u32,
    /// Does MongoDB's newer engine run this? It words its errors differently.
    slots: bool,
    /// What the operator worked out from its constant arguments.
    kept: OnceLock<Arc<dyn Any + Send + Sync>>,
}
impl Clone for Call {
    fn clone(&self) -> Call {
        Call { op: self.op, args: self.args.clone(), given: self.given, slots: self.slots, kept: self.kept.clone() }
    }
}
impl std::fmt::Debug for Call {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.debug_tuple(self.op.name).field(&self.args).finish()
    }
}
impl Call {
    pub fn new(op: &'static Op, args: Vec<Ex>) -> Call {
        Call { op, args, given: u32::MAX, slots: slots::reading(), kept: OnceLock::new() }
    }
    /// A call that already has what `keep` would make.
    pub fn with<T: Any + Send + Sync>(op: &'static Op, args: Vec<Ex>, made: T) -> Call {
        Call { kept: OnceLock::from(Arc::new(made) as Arc<dyn Any + Send + Sync>), ..Call::new(op, args) }
    }
    pub fn name(&self) -> &'static str {
        self.op.name
    }
    /// Was this argument with a name given?
    pub fn has(&self, i: usize) -> bool {
        i < self.args.len() && self.given >> i & 1 == 1
    }
    /// Something made from constant arguments, once for all documents. Every use of one operator must ask for the same type.
    pub fn keep<T: Any + Send + Sync>(&self, make: impl FnOnce() -> T) -> &T {
        self.kept.get_or_init(|| Arc::new(make())).downcast_ref().expect("one type for each operator")
    }
    /// The value of a constant argument.
    pub fn constant(&self, i: usize) -> Option<El<'_>> {
        self.args.get(i)?.constant()
    }
    /// The expression, already worked out if the arguments are constant.
    pub fn fold(mut self) -> Ex {
        let fixed = self.op.pure && self.args.iter().all(|a| matches!(a, Ex::Const(_)));
        self.slots &= !fixed;
        let x = Ex::Call(Box::new(self));
        if fixed { x.settled() } else { x }
    }
    pub fn eval<'a>(&'a self, c: &Ctx<'a>) -> Res<V<'a>> {
        let r = self.value(c);
        if self.slots { r.map_err(|e| slots::reworded(self.op.name, e)) } else { r }
    }
    /// Writes the text that an operator of that kind gives.
    pub fn write<'a>(&'a self, f: Text, c: &Ctx<'a>, o: &mut Vec<u8>) -> Res<bool> {
        let r = f(self, c, o);
        if self.slots { r.map_err(|e| slots::reworded(self.op.name, e)) } else { r }
    }
    #[inline]
    fn value<'a>(&'a self, c: &Ctx<'a>) -> Res<V<'a>> {
        let f = match self.op.run {
            Run::Lazy(f) => return f(self, c),
            Run::Text(f) => {
                let mut o = Vec::with_capacity(64);
                o.extend_from_slice(&[0; 4]);
                if !f(self, c, &mut o)? {
                    return Ok(V::null());
                }
                end_text(0, &mut o);
                return Ok(V::own(STR, o));
            }
            Run::Values(f) => f,
        };
        match &self.args[..] {
            [] => f(self, &mut []),
            [x] => self.on(f, &mut [x.eval(c)?]),
            [x, y] => self.on(f, &mut [x.eval(c)?, y.eval(c)?]),
            [x, y, z] => self.on(f, &mut [x.eval(c)?, y.eval(c)?, z.eval(c)?]),
            v => self.on(f, &mut values(v, c)?),
        }
    }
    #[inline]
    fn on<'a>(&self, f: Values, v: &mut [V<'a>]) -> Res<V<'a>> {
        // most operators look at all of their arguments
        work::spend(v.iter().map(|x| x.b.len() / 16 + 1).sum())?;
        f(self, v)
    }
}
/// Completes a text that begins at `at` with room for its length.
pub fn end_text(at: usize, o: &mut Vec<u8>) {
    o.push(0);
    let n = (o.len() - at - 4) as u32;
    o[at..at + 4].copy_from_slice(&n.to_le_bytes());
}
/// The values of a list, with an eye on the size of all of it.
pub fn values<'a>(v: &'a [Ex], c: &Ctx<'a>) -> Res<Vec<V<'a>>> {
    let mut size = 0;
    let mut o = Vec::with_capacity(v.len());
    for x in v {
        let v = x.eval(c)?;
        if let Bytes::Owned(b) = &v.b {
            size += b.len();
            work::room(size)?;
        }
        o.push(v);
    }
    Ok(o)
}

// ---- reading arguments ----

/// Reads the arguments of an operator that takes a list.
pub fn list(name: &str, e: &El, min: usize, max: usize) -> Res<Vec<Ex>> {
    let v = if e.t == ARRAY { iter(e.v).map(|x| parse(&x)).collect::<Res<Vec<_>>>()? } else { vec![parse(e)?] };
    let n = v.len();
    if (min..=max).contains(&n) {
        return Ok(v);
    }
    if min == max {
        return err(16020, format!("Expression {name} takes exactly {min} arguments. {n} were passed in."));
    }
    err(28667, format!("Expression {name} takes at least {min} arguments, and at most {max}, but {n} were passed in."))
}
/// What can be wrong with arguments that have names.
pub enum Wrong<'a> {
    /// They are not in an object.
    Shape(&'a El<'a>),
    Unknown(&'a str),
    Missing(&'static str),
}
/// Reads arguments with names, those after "|" being optional. `wrong` gives the operator's own error.
/// They stand in the call in the order of `names`, not counting the "|".
pub fn named(op: &'static Op, e: &El, names: &[&'static str], wrong: fn(&'static str, Wrong) -> Err) -> Res<Call> {
    if e.t != DOC {
        return Err(wrong(op.name, Wrong::Shape(e)));
    }
    let must = names.iter().position(|n| *n == "|").unwrap_or(names.len());
    let names = || names.iter().filter(|n| **n != "|");
    let mut c = Call::new(op, names().map(|_| Ex::Const(V::missing())).collect());
    c.given = 0;
    for x in iter(e.v) {
        let k = key_str(x.key)?;
        let Some(i) = names().position(|n| *n == k) else { return Err(wrong(op.name, Wrong::Unknown(k))) };
        c.args[i] = parse(&x)?;
        c.given |= 1 << i;
    }
    match names().take(must).enumerate().find(|(i, _)| !c.has(*i)) {
        Some((_, n)) => Err(wrong(op.name, Wrong::Missing(n))),
        None => Ok(c),
    }
}
/// An error to give back from `wrong`.
pub fn fault(code: i32, msg: impl Into<String>) -> Err {
    Err { code, msg: msg.into(), extra: vec![] }
}

// ---- making values ----

pub const EMPTY_ARRAY: V<'static> = V { t: ARRAY, b: Bytes::Borrowed(EMPTY) };
/// An array of computed values, within the limits on work and size.
pub fn array<'x>(items: impl IntoIterator<Item = V<'x>>) -> Res<V<'static>> {
    let mut o = Vec::new();
    let at = o.begin();
    for (i, v) in items.into_iter().enumerate() {
        work::spend(4 + v.b.len() / 64)?;
        work::room(o.len() + v.b.len())?;
        o.raw(if v.t == MISSING { NULL } else { v.t }, &idx(i), &v.b);
    }
    o.end(at);
    Ok(V::own(ARRAY, o))
}
