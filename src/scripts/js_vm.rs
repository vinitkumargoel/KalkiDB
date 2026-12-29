//! What JavaScript values are and where they live. Everything a script makes is held by number in the lists of one Vm, so
//! cycles need no care: what cannot be reached is swept, and nearly all of it goes at the end of a call.
use crate::types::bson::*;
use crate::base::err::{Err, INTERRUPTED, JS_INTERPRETER_FAILURE};
use crate::scripts::js_comp::Module;
use crate::scripts::js_lib::{self, Class, Spec};
use crate::scripts::js_num;
use crate::scripts::js_parse::{Bin, Text};
use crate::scripts::js_run::Frame;
use crate::scripts::js_text::Subject;
use crate::base::work::{self, Mem};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

pub type Id = u32;
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Val {
    #[default]
    Undef,
    Null,
    Bool(bool),
    Num(f64),
    Str(Id),
    Obj(Id),
    Sym(Key),
    Big(Id),
    /// Where a variable lives that several functions use. Scripts never see one.
    Cell(Id),
    /// A gap in an array, or a variable before its declaration.
    Hole,
}
use Val::*;

#[path = "js_ops.rs"]
mod ops;

/// The name of a property: an array index, or a number in the list of names or of symbols.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Key(pub u32);
const INDEX: u32 = 1 << 31;
const SYM: u32 = 1 << 30;
impl Key {
    pub fn index(i: u32) -> Key {
        Key(INDEX | i)
    }
    #[inline]
    pub fn as_index(self) -> Option<u32> {
        (self.0 & INDEX != 0).then_some(self.0 & !INDEX)
    }
    pub fn is_symbol(self) -> bool {
        self.0 & (INDEX | SYM) == SYM
    }
}
/// Names the engine itself uses, in this order at the start of the list.
macro_rules! keys {
    ($($c:ident = $s:expr),* $(,)?) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        enum KeyNo { $($c),* }
        #[allow(dead_code)] // each name has one, needed or not
        pub mod key {
            use super::{Key, KeyNo};
            $(pub const $c: Key = Key(KeyNo::$c as u32);)*
        }
        const KEYS: &[&str] = &[$($s),*];
    };
}
#[rustfmt::skip]
keys!(
    EMPTY = "", LENGTH = "length", PROTOTYPE = "prototype", CONSTRUCTOR = "constructor", NAME = "name", MESSAGE = "message", STACK = "stack",
    NEXT = "next", RETURN = "return", THROW = "throw", DONE = "done", VALUE = "value", TO_STRING = "toString", VALUE_OF = "valueOf",
    TO_JSON = "toJSON", CALLEE = "callee", GET = "get", SET = "set", ENUMERABLE = "enumerable", CONFIGURABLE = "configurable",
    WRITABLE = "writable", INDEX = "index", INPUT = "input", GROUPS = "groups", LAST_INDEX = "lastIndex", RAW = "raw", TOJSON = "tojson",
    CAUSE = "cause", ERRORS = "errors", PROTO = "__proto__", REF = "$ref", ID = "$id", DB = "$db", T = "t", I = "i", CODE = "code",
    SCOPE = "scope", REASON = "reason", THEN = "then", OBJ = "obj"
);
#[rustfmt::skip]
pub const SYMBOLS: &[&str] = &["iterator", "asyncIterator", "hasInstance", "toPrimitive", "toStringTag", "species", "isConcatSpreadable", "unscopables", "match", "matchAll", "replace", "search", "split"];
pub const ITERATOR: Key = Key(SYM);
pub const HAS_INSTANCE: Key = Key(SYM | 2);
pub const TO_PRIMITIVE: Key = Key(SYM | 3);
pub const TO_STRING_TAG: Key = Key(SYM | 4);
pub fn well_known(i: usize) -> Key {
    Key(SYM | i as u32)
}

/// The names of everything built in, made at the first use of JavaScript and shared by all.
struct Names {
    list: Vec<&'static str>,
    find: HashMap<&'static str, u32>,
}
fn built_in() -> &'static Names {
    static N: OnceLock<Names> = OnceLock::new();
    N.get_or_init(|| {
        let mut n = Names { list: vec![], find: HashMap::new() };
        for s in KEYS.iter().copied().chain(js_lib::all_names()) {
            if !n.find.contains_key(s) {
                n.find.insert(s, n.list.len() as u32);
                n.list.push(s);
            }
        }
        n
    })
}

/// Why running stops: something was thrown, or the command has to end.
#[derive(Debug)]
pub enum Stop {
    Throw(Val),
    Fatal(Box<Err>),
}
pub type R<T> = Result<T, Stop>;
impl From<Err> for Stop {
    fn from(e: Err) -> Stop {
        Stop::Fatal(Box::new(e))
    }
}

pub enum Chars {
    Flat(Text),
    /// Two strings one after the other, put together only when somebody looks.
    Cat(Id, Id, u32),
}
struct StrSlot {
    s: Chars,
    keep: bool,
    mark: bool,
}

pub const W: u8 = 1;
pub const EN: u8 = 2;
pub const CF: u8 = 4;
/// The value is a pair of functions.
pub const ACC: u8 = 8;
pub const DATA: u8 = W | EN | CF;
#[derive(Clone, Copy)]
pub struct Prop {
    pub key: Key,
    pub flags: u8,
    pub val: Val,
}
/// Arguments of a library function: where they start on the stack, and how many.
pub struct Args(pub usize, pub usize);
pub type Native = fn(&mut Js, Val, &Args) -> R<Val>;

pub struct Closure {
    pub module: u32,
    pub code: u32,
    pub ups: Box<[Id]>,
    /// For arrows: what `this` and new.target are outside.
    pub this: Val,
    pub target: Val,
    /// The object super looks above.
    pub home: Id,
    /// A class's fields: name, and the function that computes the value.
    pub fields: Vec<(Key, Val)>,
}
/// Where a document's bytes are: in one of the call's documents, or its own.
#[derive(Clone)]
pub enum Src {
    Arg(u32),
    Own(Arc<[u8]>),
}
/// A document, read field by field as the script asks. Fields that were read as objects or strings, and all of them once
/// the script changes one, are kept as properties.
pub struct Bson {
    pub src: Src,
    pub at: u32,
    pub len: u32,
    pub full: bool,
}
pub enum Bytes<'a> {
    Ref(&'a [u8]),
    Own(Arc<[u8]>, usize, usize),
}
impl std::ops::Deref for Bytes<'_> {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Bytes::Ref(b) => b,
            Bytes::Own(b, from, to) => &b[*from..*to],
        }
    }
}
#[derive(Clone, Copy, PartialEq)]
pub enum Part {
    Keys,
    Values,
    Both,
    /// Something of the script's own, with this function for its next value.
    Js(Val),
}
pub struct Iter {
    pub of: Val,
    pub at: u32,
    pub part: Part,
    /// The `round` of the Map or Set that `at` counts in.
    pub round: u32,
}
#[derive(PartialEq, Eq, Hash, Clone)]
pub enum MapKey {
    S(Text),
    N(u64),
    B(i128),
    O(u8, u32),
}
impl MapKey {
    /// What it takes besides its place in the table.
    pub fn bytes(&self) -> usize {
        if let MapKey::S(t) = self { t.bytes() } else { 0 }
    }
}
#[derive(Default)]
pub struct Table {
    pub find: HashMap<MapKey, u32>,
    /// What the text in the keys takes.
    pub bytes: usize,
    pub list: Vec<(Val, Val)>,
    /// The furthest place in the list any walk has reached. The list is never cut shorter, so that a walk finds what is
    /// added after it.
    pub walked: u32,
    /// How often the list was started over. A walk that saw another count starts at the front again.
    pub round: u32,
}
pub struct Gen {
    pub frame: Option<Frame>,
    pub stack: Vec<Val>,
    pub running: bool,
}
/// Where an error was made.
#[derive(Default, Clone, Debug)]
pub struct Trace {
    pub line: u32,
    pub col: u32,
    pub stack: String,
    /// MongoDB's own functions throw errors with a code.
    pub code: i32,
}
pub struct Re {
    pub re: Arc<crate::regexes::regex::Regex>,
    pub src: Box<str>,
    pub flags: Box<str>,
    pub last: f64,
}
pub enum Kind {
    Plain,
    Array(Vec<Val>),
    /// What `arguments` is.
    Args,
    Func(Box<Closure>),
    Native(&'static Spec, Option<Class>),
    Bound(Box<(Val, Val, Vec<Val>)>),
    /// A getter and a setter.
    Pair(Val, Val),
    Boxed(Val),
    Big(Box<i128>),
    Date(f64),
    Regex(Box<Re>),
    Map(Box<Table>),
    Set(Box<Table>),
    Iter(Box<Iter>),
    Gen(Box<Gen>),
    Error(Box<Trace>),
    Bson(Box<Bson>),
    /// A value of MongoDB's that JavaScript has no equal for: its type and its bytes.
    Mongo(u8, Box<[u8]>),
}
pub const FIXED: u8 = 1; // no new properties
pub const KEEP: u8 = 2; // lives as long as the Vm
const MARK: u8 = 4;
pub const LAZY: u8 = 8; // has properties in a table of the library
pub const FROZEN: u8 = 16; // an array whose items cannot change
const FN_INIT: u8 = 32; // name, length and prototype have been made
const FREE: u8 = 64;
pub const DBREF: u8 = 128;
pub struct Obj {
    pub proto: Id,
    pub flags: u8,
    pub kind: Kind,
    pub props: Vec<Prop>,
    find: Option<Box<Index>>,
}
/// Where the properties of an object with many are.
struct Index {
    at: HashMap<Key, u32>,
    /// How many places of deleted properties are still in the list.
    gaps: usize,
}
/// What such a place has for a name. No property is called that.
const GAP: Key = Key(INDEX - 1);
impl Obj {
    #[inline]
    pub fn find(&self, k: Key) -> Option<usize> {
        match &self.find {
            Some(f) => f.at.get(&k).map(|i| *i as usize),
            None => self.props.iter().position(|p| p.key == k),
        }
    }
    pub fn push(&mut self, p: Prop) {
        self.props.push(p);
        let n = self.props.len();
        if let Some(f) = &mut self.find {
            f.at.insert(p.key, n as u32 - 1);
        } else if n > 12 {
            self.index();
        }
    }
    fn index(&mut self) {
        if self.find.as_ref().is_some_and(|f| f.gaps > 0) {
            self.props.retain(|p| p.key != GAP);
        }
        self.find = (self.props.len() > 12).then(|| Box::new(Index { at: self.props.iter().enumerate().rev().map(|(i, p)| (p.key, i as u32)).collect(), gaps: 0 }));
    }
    fn remove(&mut self, i: usize) {
        match &mut self.find {
            // moving up the rest for each of many would take long, so that is done when half are gone. A stored document
            // can have a name twice: then the second one shows now
            Some(f) if f.at.len() + f.gaps == self.props.len() => {
                f.at.remove(&self.props[i].key);
                f.gaps += 1;
                self.props[i] = Prop { key: GAP, flags: 0, val: Hole };
                if f.at.len() <= 12 || f.gaps > f.at.len() {
                    self.index();
                }
            }
            f => {
                let many = f.is_some();
                self.props.remove(i);
                if many {
                    self.index();
                }
            }
        }
    }
}
/// A program brought into a Vm: its names and constants in the Vm's own terms.
pub struct Loaded {
    pub m: Arc<Module>,
    pub keys: Box<[Key]>,
    pub lits: Box<[Val]>,
}

/// Most bytes a script may hold, as MongoDB's default.
pub const MAX_HEAP: usize = 100 << 20;
pub const MAX_STR: usize = (1 << 30) - 2;
/// What a job in the queue takes.
pub const JOB: usize = size_of::<[Val; 2]>();
const FIRST_GC: usize = 4 << 20;
/// Units of work a script does before it reports them.
pub const TICKS: u32 = 4096;
/// How long one call may take when the command has no limit of its own.
const LONGEST: Duration = Duration::from_secs(60);

/// Which places of a list are free, and which hold something that stays between calls.
#[derive(Default)]
struct Slots {
    free: Vec<Id>,
    /// The first so many of `free` are, the rest were handed out since the last sweep.
    left: usize,
    kept: Vec<Id>,
    /// How long the list was after the last sweep, if every place in it was free or in `kept` then, or 0.
    known: usize,
}
impl Slots {
    #[inline]
    fn take(&mut self) -> Option<Id> {
        self.left = self.left.checked_sub(1)?;
        Some(self.free[self.left])
    }
    /// Empties what need not stay, and leaves the rest in `kept`. After a call this looks only at what the call was given:
    /// one large document can leave many free places in front of something that is kept.
    fn sweep<T>(&mut self, list: &mut Vec<T>, marked: bool, stays: impl Fn(&T) -> bool, empty: impl Fn(&mut T)) {
        if marked || self.known == 0 {
            *self = Slots { free: std::mem::take(&mut self.free), ..Default::default() };
            self.free.clear();
        }
        while list.len() > self.known && !stays(&list[list.len() - 1]) {
            list.pop();
        }
        let (from, mut n) = (self.left, self.left);
        for at in from..self.free.len() {
            let i = self.free[at];
            if stays(&list[i as usize]) {
                self.kept.push(i);
            } else {
                empty(&mut list[i as usize]);
                self.free[n] = i;
                n += 1;
            }
        }
        self.free.truncate(n);
        for (i, x) in list.iter_mut().enumerate().skip(self.known) {
            if stays(x) {
                self.kept.push(i as u32);
            } else {
                empty(x);
                self.free.push(i as u32);
            }
        }
        self.left = self.free.len();
        // what a collection in the middle of a call leaves need not stay when the call ends
        self.known = if marked { 0 } else { list.len() };
        debug_assert!({
            let mut seen = vec![0; list.len()];
            self.free.iter().for_each(|i| seen[*i as usize] += 1);
            self.kept.iter().for_each(|i| seen[*i as usize] += 2);
            list.iter().zip(seen).all(|(x, n)| n == 1 + stays(x) as u8)
        });
    }
}

/// The state scripts of one query run in. Kept between documents, because global variables are.
#[derive(Default)]
pub struct Vm {
    pub objs: Vec<Obj>,
    free_objs: Slots,
    strs: Vec<StrSlot>,
    free_strs: Slots,
    pub cells: Vec<Val>,
    cell_marks: Vec<bool>,
    free_cells: Vec<Id>,
    names: Vec<Text>,
    find: HashMap<Text, u32>,
    symbols: Vec<Text>,
    pub registry: HashMap<Text, Key>,
    lazy: HashMap<Id, &'static [Spec]>,
    pub protos: Vec<Id>,
    pub ctors: Vec<Id>,
    pub mods: Vec<Arc<Loaded>>,
    /// Values made once: functions of a query, and what the library wrote in JavaScript.
    pub made: HashMap<usize, Val>,
    /// Functions of the query in the order of their first use: error messages number them.
    pub used: Vec<Arc<Module>>,
    /// When the running call was first looked at.
    pub began: Option<Instant>,
    pub stack: Vec<Val>,
    pub frames: Vec<Frame>,
    /// What library functions hold on to while scripts run below them.
    pub temp: Vec<Val>,
    pub global: Id,
    /// Have the global variables of a command been made?
    pub scoped: bool,
    pub bytes: usize,
    /// The part of it that no sweep frees: names, symbols, programs, and what library functions are putting together.
    held: usize,
    pub gc_at: usize,
    pub mem: Mem,
    pub nest: u32,
    /// The instruction after the one being run.
    pub pc: usize,
    pub ticks: u32,
    /// New objects go on `temp`.
    pub in_native: bool,
    /// A library function runs: messages cannot say what the script's instruction works on.
    pub quiet: bool,
    /// Something that outlives calls refers to values made in one.
    pub rooted: bool,
    pub thrown: Trace,
    /// The value a generator was ended with.
    pub ended: Val,
    /// The document of a $where.
    pub doc: Val,
    pub regexes: HashMap<(Box<str>, Box<str>), Arc<crate::regexes::regex::Regex>>,
    /// The text a pattern was last used on. Goes when strings are freed, as their numbers are used again.
    pub subject: Option<(Id, Subject)>,
    /// Arrays that are being joined, and where Math.random stands.
    pub joining: Vec<Id>,
    pub random: u64,
    pub jobs: std::collections::VecDeque<[Val; 2]>,
    /// Scripts are the user's own, in `kalkidb shell`: they may run for as long as they like, and whole numbers become 32 bit ones.
    pub shell: bool,
    /// Most bytes they may hold.
    pub most: usize,
    /// Objects that have properties of any name, and the function that makes them: db.birds in the shell.
    pub open: (Vec<Id>, Val),
}
/// A Vm at work on some documents.
pub struct Js<'a> {
    pub vm: &'a mut Vm,
    pub docs: Vec<&'a [u8]>,
    pub emit: Option<Emit<'a>>,
}
pub type Emit<'a> = &'a mut (dyn FnMut(V<'static>, V<'static>) -> crate::base::err::Res<()> + 'a);
impl std::ops::Deref for Js<'_> {
    type Target = Vm;
    #[inline]
    fn deref(&self) -> &Vm {
        self.vm
    }
}
impl std::ops::DerefMut for Js<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Vm {
        self.vm
    }
}

impl Vm {
    pub fn new() -> Vm {
        let mut vm = Vm { gc_at: FIRST_GC, most: MAX_HEAP, protos: vec![0; Class::COUNT], ctors: vec![0; Class::COUNT], ..Default::default() };
        // number 0 means "none"
        vm.objs.push(Obj { proto: 0, flags: KEEP | FIXED, kind: Kind::Plain, props: vec![], find: None });
        vm.symbols = SYMBOLS.iter().map(|s| Text::new(&format!("Symbol.{s}"))).collect();
        vm
    }

    // ---- making and freeing ----

    /// Counts memory that a value takes.
    pub fn grow(&mut self, n: usize) -> R<()> {
        self.bytes += n;
        // garbage of one instruction or library call can pass the limit for a moment
        if self.bytes > 2 * self.most { Err(self.full()) } else { Ok(()) }
    }
    /// Counts memory that stays for as long as the Vm. `work` and `safe_point` see when it is too much.
    pub fn hold_bytes(&mut self, n: usize) {
        self.held += n;
        self.bytes += n;
    }
    /// May so much more be taken at once?
    pub fn fits(&self, n: usize) -> R<()> {
        if self.bytes.saturating_add(n) > 2 * self.most { Err(self.full()) } else { Ok(()) }
    }
    pub fn full(&self) -> Stop {
        Err { code: JS_INTERPRETER_FAILURE, msg: "e-runtime message : 'uncaught exception: out of memory', file : 'none', line : 0, column : 1".into(), extra: vec![] }.into()
    }
    pub fn make(&mut self, kind: Kind, proto: Id) -> R<Id> {
        self.grow(size_of::<Obj>() + 16)?;
        let o = Obj { proto, flags: 0, kind, props: vec![], find: None };
        let id = match self.free_objs.take() {
            Some(i) => {
                self.objs[i as usize] = o;
                i
            }
            None => {
                self.objs.push(o);
                self.objs.len() as u32 - 1
            }
        };
        if self.in_native {
            self.temp.push(Obj(id));
        }
        Ok(id)
    }
    pub fn text(&mut self, t: Text) -> R<Id> {
        self.grow(48 + if let Text::W(w) = &t { w.len() * 2 } else { t.len() })?;
        Ok(self.string_slot(Chars::Flat(t)))
    }
    fn string_slot(&mut self, s: Chars) -> Id {
        let s = StrSlot { s, keep: false, mark: false };
        let id = match self.free_strs.take() {
            Some(i) => {
                self.strs[i as usize] = s;
                i
            }
            None => {
                self.strs.push(s);
                self.strs.len() as u32 - 1
            }
        };
        if self.in_native {
            self.temp.push(Str(id));
        }
        id
    }
    pub fn str(&mut self, s: &str) -> R<Val> {
        Ok(Str(self.text(Text::new(s))?))
    }
    pub fn cell(&mut self, v: Val) -> R<Val> {
        self.grow(17)?;
        Ok(Cell(match self.free_cells.pop() {
            Some(i) => {
                self.cells[i as usize] = v;
                i
            }
            None => {
                self.cells.push(v);
                self.cells.len() as u32 - 1
            }
        }))
    }
    pub fn keep(&mut self, v: Val) {
        match v {
            Obj(o) => self.objs[o as usize].flags |= KEEP,
            Str(s) => self.strs[s as usize].keep = true,
            _ => {}
        }
    }
    /// Frees what cannot be reached. With the call's documents given, objects that stay get copies of what they need.
    pub fn collect(&mut self, detach: Option<&[&[u8]]>) {
        self.cell_marks.resize(self.cells.len(), false);
        let mut todo: Vec<Val> = self.stack.clone();
        todo.extend_from_slice(&self.temp);
        todo.extend([self.ended, self.doc, self.open.1]);
        todo.extend(self.made.values());
        for f in &self.frames {
            todo.extend([f.this, f.target, Obj(f.func), Obj(f.gener)]);
        }
        todo.extend(self.jobs.iter().flatten());
        todo.extend(self.objs.iter().enumerate().filter(|o| o.1.flags & KEEP != 0).map(|o| Obj(o.0 as u32)));
        while let Some(v) = todo.pop() {
            match v {
                Str(i) => {
                    let s = &mut self.strs[i as usize];
                    if !s.mark {
                        s.mark = true;
                        if let Chars::Cat(a, b, _) = s.s {
                            todo.extend([Str(a), Str(b)]);
                        }
                    }
                }
                Cell(i) => {
                    if !std::mem::replace(&mut self.cell_marks[i as usize], true) {
                        todo.push(self.cells[i as usize]);
                    }
                }
                Big(i) | Obj(i) => {
                    let o = &mut self.objs[i as usize];
                    if o.flags & (MARK | FREE) != 0 {
                        continue;
                    }
                    o.flags |= MARK;
                    todo.push(Obj(o.proto));
                    todo.extend(o.props.iter().map(|p| p.val));
                    match &mut o.kind {
                        Kind::Array(a) => todo.extend_from_slice(a),
                        Kind::Func(c) => {
                            todo.extend([c.this, c.target, Obj(c.home)]);
                            todo.extend(c.ups.iter().map(|u| Cell(*u)));
                            todo.extend(c.fields.iter().map(|f| f.1));
                        }
                        Kind::Bound(b) => {
                            todo.extend([b.0, b.1]);
                            todo.extend_from_slice(&b.2);
                        }
                        Kind::Pair(a, b) => todo.extend([*a, *b]),
                        Kind::Boxed(v) => todo.push(*v),
                        Kind::Map(t) | Kind::Set(t) => t.list.iter().for_each(|x| todo.extend([x.0, x.1])),
                        Kind::Iter(i) => {
                            todo.push(i.of);
                            if let Part::Js(f) = i.part {
                                todo.push(f);
                            }
                        }
                        Kind::Gen(g) => {
                            todo.extend_from_slice(&g.stack);
                            if let Some(f) = &g.frame {
                                todo.extend([f.this, f.target, Obj(f.func)]);
                            }
                        }
                        Kind::Bson(b) => {
                            if let (Src::Arg(i), Some(docs)) = (&b.src, detach) {
                                let own = &docs[*i as usize][b.at as usize..(b.at + b.len) as usize];
                                (b.src, b.at) = (Src::Own(own.into()), 0);
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        self.sweep(true);
        self.gc_at = (self.bytes * 2).max(FIRST_GC);
    }
    /// Frees what is not marked, or not to be kept when nothing was marked, and counts again what is held.
    pub fn sweep(&mut self, marked: bool) {
        let stay = if marked { KEEP | MARK } else { KEEP };
        self.bytes = self.held + self.jobs.len() * JOB;
        self.subject = None;
        self.free_objs.sweep(
            &mut self.objs,
            marked,
            |o| o.flags & stay != 0,
            |o| {
                if o.flags & FREE == 0 {
                    *o = Obj { proto: 0, flags: FREE, kind: Kind::Plain, props: vec![], find: None };
                }
            },
        );
        let mut shared = HashSet::new();
        for i in &self.free_objs.kept {
            let o = &mut self.objs[*i as usize];
            o.flags &= !MARK;
            self.bytes += size_of::<Obj>() + 16 + o.props.capacity() * size_of::<Prop>();
            self.bytes += match &o.kind {
                Kind::Array(a) => a.capacity() * size_of::<Val>(),
                Kind::Map(t) | Kind::Set(t) => t.list.capacity() * 80 + t.bytes,
                // all objects of a document can be in the same bytes, which count once
                Kind::Bson(b) => match &b.src {
                    Src::Own(b) if Arc::strong_count(b) == 1 || shared.insert(b.as_ptr()) => b.len(),
                    _ => 0,
                },
                Kind::Mongo(_, b) => b.len(),
                Kind::Gen(g) => g.stack.capacity() * size_of::<Val>(),
                Kind::Func(_) => 96,
                _ => 0,
            };
        }
        self.free_strs.sweep(&mut self.strs, marked, |s| s.keep || marked && s.mark, |s| s.s = Chars::Flat(Text::A(Box::new([]))));
        for i in &self.free_strs.kept {
            let s = &mut self.strs[*i as usize];
            s.mark = false;
            self.bytes += 48
                + match &s.s {
                    Chars::Flat(Text::A(b)) => b.len(),
                    Chars::Flat(Text::W(b)) => b.len() * 2,
                    _ => 0,
                };
        }
        if marked {
            (self.free_objs.kept, self.free_strs.kept) = (vec![], vec![]);
        }
        self.free_cells.clear();
        if marked {
            for (i, m) in self.cell_marks.iter_mut().enumerate() {
                if !std::mem::take(m) {
                    self.cells[i] = Undef;
                    self.free_cells.push(i as u32);
                }
            }
        } else {
            self.cells.clear();
            self.cell_marks.clear();
        }
        self.bytes += self.cells.len() * 17;
        // one large document must not make every later sweep slow or keep its memory
        if self.objs.capacity() > 4096 && self.objs.len() < self.objs.capacity() / 8 {
            self.objs.shrink_to_fit();
        }
        if self.strs.capacity() > 4096 && self.strs.len() < self.strs.capacity() / 8 {
            self.strs.shrink_to_fit();
        }
        if self.cells.capacity() > 4096 && self.cells.len() < self.cells.capacity() / 8 {
            self.cells.shrink_to_fit();
        }
    }

    // ---- names ----

    pub fn name_of(&self, k: Key) -> Text {
        if let Some(i) = k.as_index() {
            return Text::new(&i.to_string());
        }
        if k.is_symbol() {
            return self.symbols[(k.0 & !SYM) as usize].clone();
        }
        let b = built_in();
        match b.list.get(k.0 as usize) {
            Some(s) => Text::new(s),
            None => self.names[k.0 as usize - b.list.len()].clone(),
        }
    }
    pub fn key_str(&self, k: Key) -> String {
        self.name_of(k).string()
    }
    pub fn key(&mut self, t: &Text) -> Key {
        if let Some(i) = t.index() {
            return Key::index(i);
        }
        if let Text::A(b) = t
            && let Some(&i) = std::str::from_utf8(b).ok().and_then(|s| built_in().find.get(s))
        {
            return Key(i);
        }
        if let Some(&i) = self.find.get(t) {
            return Key(i);
        }
        let i = (built_in().list.len() + self.names.len()) as u32;
        self.names.push(t.clone());
        self.find.insert(t.clone(), i);
        self.hold_bytes(2 * t.bytes() + 100); // names stay until the query ends
        Key(i)
    }
    pub fn key_from(&mut self, s: &str) -> Key {
        self.key(&Text::new(s))
    }
    pub fn symbol(&mut self, t: Text) -> Key {
        self.hold_bytes(t.bytes() + 120);
        self.symbols.push(t);
        Key(SYM | (self.symbols.len() as u32 - 1))
    }
    /// A key as a value: text or a symbol.
    pub fn key_val(&mut self, k: Key) -> R<Val> {
        if k.is_symbol() { Ok(Sym(k)) } else { Ok(Str(self.text(self.name_of(k))?)) }
    }
    /// The names a query has used count for good. Too many of them and its state starts afresh.
    pub fn bloated(&self) -> bool {
        self.names.len() > 100_000 || self.symbols.len() > 100_000 || self.mods.len() > 10_000 || self.held > MAX_HEAP / 4
    }
}

impl<'a> Js<'a> {
    // ---- text ----

    pub fn len(&self, s: Id) -> usize {
        match &self.strs[s as usize].s {
            Chars::Flat(t) => t.len(),
            Chars::Cat(_, _, n) => *n as usize,
        }
    }
    /// Text that has been put together already.
    fn peek(&self, s: Id) -> &Text {
        let Chars::Flat(t) = &self.vm.strs[s as usize].s else { unreachable!() };
        t
    }
    /// The text of a string, put together when it was in pieces.
    pub fn flat(&mut self, s: Id) -> &Text {
        if let Chars::Cat(..) = self.strs[s as usize].s {
            let n = self.len(s);
            let mut todo = vec![s];
            let mut o: Vec<u8> = Vec::with_capacity(n);
            let mut wide: Vec<u16> = vec![];
            while let Some(i) = todo.pop() {
                match &self.strs[i as usize].s {
                    Chars::Cat(a, b, _) => todo.extend([*b, *a]),
                    Chars::Flat(Text::A(b)) if wide.is_empty() => o.extend_from_slice(b),
                    Chars::Flat(Text::A(b)) => wide.extend(b.iter().map(|&c| c as u16)),
                    Chars::Flat(Text::W(b)) => {
                        if wide.is_empty() {
                            wide.reserve_exact(n);
                            wide.extend(std::mem::take(&mut o).iter().map(|&c| c as u16));
                        }
                        wide.extend_from_slice(b);
                    }
                }
            }
            self.vm.bytes += if wide.is_empty() { n } else { 2 * n };
            self.vm.ticks += n as u32 / 16;
            self.vm.strs[s as usize].s = Chars::Flat(if wide.is_empty() { Text::A(o.into()) } else { Text::W(wide.into()) });
        }
        self.peek(s)
    }
    pub fn string(&mut self, s: Id) -> String {
        self.flat(s).string()
    }
    pub fn concat(&mut self, a: Id, b: Id) -> R<Id> {
        let (x, y) = (self.len(a), self.len(b));
        if x == 0 {
            return Ok(b);
        }
        if y == 0 {
            return Ok(a);
        }
        if x + y > MAX_STR {
            return self.throw(Class::InternalError, "allocation size overflow");
        }
        if x + y > self.vm.most {
            return Err(self.full()); // it could never be put together
        }
        if x + y > 32 {
            self.grow(48)?;
            return Ok(self.string_slot(Chars::Cat(a, b, (x + y) as u32)));
        }
        self.flat(a);
        self.flat(b);
        let t = match (self.peek(a), self.peek(b)) {
            (Text::A(p), Text::A(q)) => Text::A([&p[..], q].concat().into()),
            (p, q) => Text::W((0..x).map(|i| p.at(i)).chain((0..y).map(|i| q.at(i))).collect()),
        };
        self.text(t)
    }
    /// Part of a string.
    pub fn slice(&mut self, s: Id, from: usize, to: usize) -> R<Val> {
        if from == 0 && to >= self.len(s) {
            return Ok(Str(s));
        }
        let t = match self.flat(s) {
            Text::A(b) => Text::A(b[from..to.max(from)].into()),
            Text::W(b) => Text::wide(b[from..to.max(from)].to_vec()),
        };
        Ok(Str(self.text(t)?))
    }
    pub fn same_text(&mut self, a: Id, b: Id) -> bool {
        if a == b {
            return true;
        }
        if self.len(a) != self.len(b) {
            return false;
        }
        self.flat(a);
        self.flat(b);
        self.peek(a) == self.peek(b)
    }
    pub fn cmp_text(&mut self, a: Id, b: Id) -> std::cmp::Ordering {
        self.flat(a);
        self.flat(b);
        match (self.peek(a), self.peek(b)) {
            (Text::A(p), Text::A(q)) => p.cmp(q),
            (p, q) => (0..p.len()).map(|i| p.at(i)).cmp((0..q.len()).map(|i| q.at(i))),
        }
    }

    // ---- errors ----

    pub fn throw<T>(&mut self, c: Class, msg: impl AsRef<str>) -> R<T> {
        let e = self.error(c, msg.as_ref(), 0)?;
        Err(Stop::Throw(Obj(e)))
    }
    pub fn type_error<T>(&mut self, msg: impl AsRef<str>) -> R<T> {
        self.throw(Class::TypeError, msg)
    }
    pub fn range_error<T>(&mut self, msg: impl AsRef<str>) -> R<T> {
        self.throw(Class::RangeError, msg)
    }
    /// An error with a code of MongoDB's.
    pub fn mongo_error<T>(&mut self, code: i32, msg: impl AsRef<str>) -> R<T> {
        let e = self.error(Class::Error, msg.as_ref(), code)?;
        self.define(e, key::CODE, Num(code as f64), DATA)?;
        let m = self.str(msg.as_ref())?;
        self.define(e, key::REASON, m, DATA)?;
        Err(Stop::Throw(Obj(e)))
    }
    pub fn error(&mut self, c: Class, msg: &str, code: i32) -> R<Id> {
        let t = self.trace(code);
        let p = self.proto(c)?;
        let e = self.make(Kind::Error(Box::new(t)), p)?;
        let m = self.str(msg)?;
        self.o_mut(e).push(Prop { key: key::MESSAGE, flags: W | CF, val: m });
        Ok(e)
    }
    /// A value as messages show it when there are no words for where it came from.
    pub fn show(&mut self, v: Val) -> String {
        match v {
            Str(s) => {
                let s = self.string(s);
                format!("{s:?}")
            }
            Obj(o) => match &self.o(o).kind {
                Kind::Func(_) | Kind::Native(..) | Kind::Bound(_) => self.fn_text(o),
                Kind::Array(a) if a.is_empty() => "[]".into(),
                Kind::Array(_) => "(intermediate value)".into(),
                _ if self.o(o).props.is_empty() => "({})".into(),
                _ => "(intermediate value)".into(),
            },
            Sym(k) => self.key_str(k),
            v => self.display(v).unwrap_or_default(),
        }
    }
    pub fn display(&mut self, v: Val) -> R<String> {
        let s = self.to_string(v)?;
        Ok(self.string(s))
    }
    pub fn no_prop<T>(&mut self, v: Val, k: Key) -> R<T> {
        let what = if v == Null { "null" } else { "undefined" };
        let about = self.about();
        let k = if k.is_symbol() || k.as_index().is_some() { self.key_str(k) } else { format!("\"{}\"", self.key_str(k)) };
        self.type_error(if about == what || about.is_empty() { format!("can't access property {k} of {what}") } else { format!("can't access property {k}, {about} is {what}") })
    }

    // ---- counting ----

    /// Reports work, which may end the command.
    pub fn work(&mut self, n: usize) -> R<()> {
        self.vm.ticks = self.vm.ticks.saturating_add(n.min(u32::MAX as usize) as u32);
        // strings that were in pieces are counted when they are put together, where nothing can be refused
        self.vm.fits(0)?;
        if self.vm.ticks > TICKS { self.tick() } else { Ok(()) }
    }
    /// Does something while this much is held outside the Vm.
    pub fn holding<T>(&mut self, n: usize, f: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        self.vm.fits(n)?;
        self.vm.hold_bytes(n);
        let r = f(self);
        self.vm.held -= n;
        self.vm.bytes = self.vm.bytes.saturating_sub(n);
        r
    }
    #[cold]
    pub fn tick(&mut self) -> R<()> {
        let n = std::mem::take(&mut self.vm.ticks);
        work::spend(n as usize)?;
        if self.vm.shell {
            return Ok(());
        }
        if self.vm.began.get_or_insert_with(Instant::now).elapsed() > LONGEST {
            return Err(Err { code: INTERRUPTED, msg: "a script ran for more than 60 seconds".into(), extra: vec![] }.into());
        }
        self.vm.mem.set(self.vm.bytes >> 20 << 20)?;
        Ok(())
    }
    /// A place in a script where nothing is held outside the lists collect() knows.
    #[cold]
    pub fn safe_point(&mut self) -> R<()> {
        if self.vm.bytes > self.vm.gc_at {
            self.vm.collect(None);
            self.vm.ticks += (self.vm.objs.len() + self.vm.strs.len()) as u32 / 2;
            if self.vm.bytes > self.vm.most {
                return Err(self.vm.full());
            }
        }
        if self.vm.ticks > TICKS { self.tick() } else { Ok(()) }
    }

    // ---- objects ----

    #[inline]
    pub fn o(&self, i: Id) -> &Obj {
        &self.vm.objs[i as usize]
    }
    #[inline]
    pub fn o_mut(&mut self, i: Id) -> &mut Obj {
        &mut self.vm.objs[i as usize]
    }
    pub fn proto(&mut self, c: Class) -> R<Id> {
        let p = self.protos[c as usize];
        if p != 0 { Ok(p) } else { self.make_proto(c) }
    }
    #[cold]
    fn make_proto(&mut self, c: Class) -> R<Id> {
        let d = js_lib::def(c);
        let up = match d.up {
            Some(u) => self.proto(u)?,
            None => 0,
        };
        let kind = if c == Class::Array { Kind::Array(vec![]) } else { Kind::Plain };
        let p = self.lazy_obj(kind, up, d.proto)?;
        self.protos[c as usize] = p;
        if d.make.is_some() {
            let f = self.ctor(c)?;
            if self.o(p).find(key::CONSTRUCTOR).is_none() {
                self.o_mut(p).push(Prop { key: key::CONSTRUCTOR, flags: 0, val: Obj(f) });
            }
        }
        Ok(p)
    }
    /// An object whose properties come from a table when they are asked for.
    pub fn lazy_obj(&mut self, kind: Kind, proto: Id, t: &'static [Spec]) -> R<Id> {
        let p = self.make(kind, proto)?;
        self.o_mut(p).flags |= KEEP | LAZY | FIXED;
        self.lazy.insert(p, t);
        Ok(p)
    }
    pub fn ctor(&mut self, c: Class) -> R<Id> {
        if self.ctors[c as usize] != 0 {
            return Ok(self.ctors[c as usize]);
        }
        let d = js_lib::def(c);
        let up = if d.up == Some(Class::Error) { self.ctor(Class::Error)? } else { self.proto(Class::Function)? };
        if self.ctors[c as usize] != 0 {
            return Ok(self.ctors[c as usize]); // made on the way
        }
        let f = self.lazy_obj(Kind::Native(d.make.as_ref().unwrap(), Some(c)), up, d.statics)?;
        self.ctors[c as usize] = f;
        let p = self.proto(c)?;
        self.o_mut(f).push(Prop { key: key::PROTOTYPE, flags: 0, val: Obj(p) });
        Ok(f)
    }
    pub fn plain(&mut self) -> R<Id> {
        let p = self.proto(Class::Object)?;
        self.make(Kind::Plain, p)
    }
    pub fn array(&mut self, v: Vec<Val>) -> R<Val> {
        let p = self.proto(Class::Array)?;
        self.grow(v.capacity() * size_of::<Val>())?;
        Ok(Obj(self.make(Kind::Array(v), p)?))
    }
    /// The bytes a document is read from.
    pub fn bytes_of(&self, b: &Bson) -> Bytes<'a> {
        let (from, to) = (b.at as usize, (b.at + b.len) as usize);
        match &b.src {
            Src::Arg(i) => Bytes::Ref(&self.docs[*i as usize][from..to]),
            Src::Own(a) => Bytes::Own(a.clone(), from, to),
        }
    }
    /// A document (type DOC) at a place in another.
    pub fn bson(&mut self, src: Src, at: u32, len: u32) -> R<Val> {
        let p = self.proto(Class::Bson)?;
        Ok(Obj(self.make(Kind::Bson(Box::new(Bson { src, at, len, full: false })), p)?))
    }
    /// Reads a field of a document object. Objects and text are read once.
    fn field(&mut self, o: Id, k: Key) -> R<Option<Val>> {
        let Kind::Bson(b) = &self.o(o).kind else { return Ok(None) };
        if b.full || k.is_symbol() {
            return Ok(None);
        }
        let d = self.bytes_of(b);
        let own = built_in().list.len();
        let e = match k.as_index() {
            Some(_) => get(&d, self.key_str(k).as_bytes()),
            None if (k.0 as usize) < own => get(&d, built_in().list[k.0 as usize].as_bytes()),
            None => match &self.names[k.0 as usize - own] {
                Text::A(n) => get(&d, n),
                n => get(&d, n.string().as_bytes()),
            },
        };
        self.vm.ticks += b.len / 64;
        let Some(e) = e else { return Ok(None) };
        let v = self.load(o, &d, &e)?;
        if matches!(v, Obj(_) | Str(_)) {
            self.grow(size_of::<Prop>())?;
            self.o_mut(o).push(Prop { key: k, flags: DATA, val: v });
        }
        Ok(Some(v))
    }
    fn load(&mut self, o: Id, d: &[u8], e: &El) -> R<Val> {
        let Kind::Bson(b) = &self.o(o).kind else { unreachable!() };
        let (src, at) = (b.src.clone(), b.at);
        self.value(e, &src, at, d)
    }
    /// A stored value as a script's. d is the document it is in, which starts at `at` in src.
    pub fn value(&mut self, e: &El, src: &Src, at: u32, d: &[u8]) -> R<Val> {
        let place = (e.v.as_ptr() as usize).wrapping_sub(d.as_ptr() as usize) as u32;
        let place = place.wrapping_add(at);
        Ok(match e.t {
            I32 | DOUBLE => Num(e.as_f64()),
            STR | SYMBOL => match std::str::from_utf8(e.str_bytes()) {
                Ok(s) => self.str(s)?,
                Err(_) => self.str(&String::from_utf8_lossy(e.str_bytes()))?,
            },
            BOOL => Bool(e.v[0] != 0),
            NULL | UNDEF | MISSING => Null,
            DOC => {
                let v = self.bson(src.clone(), place, e.v.len() as u32)?;
                // a reference to another document has a type of its own
                let mut it = iter(e.v);
                if let Obj(o) = v
                    && it.next().is_some_and(|x| x.key == b"$ref")
                    && it.next().is_some_and(|x| x.key == b"$id")
                {
                    let p = self.proto(Class::DbRef)?;
                    self.o_mut(o).proto = p;
                    self.o_mut(o).flags |= DBREF;
                }
                v
            }
            ARRAY => {
                self.work(e.v.len() / 8)?;
                let v = iter(e.v).map(|x| self.value(&x, src, at, d)).collect::<R<Vec<_>>>()?;
                self.array(v)?
            }
            DATE => {
                let p = self.proto(Class::Date)?;
                Obj(self.make(Kind::Date(e.millis() as f64), p)?)
            }
            REGEX => {
                let i = nul(e.v).unwrap_or(0);
                let s = String::from_utf8_lossy(&e.v[..i]).into_owned();
                let f = String::from_utf8_lossy(&e.v[i + 1..e.v.len() - 1]).into_owned();
                crate::scripts::js_text::new_regex(self, &s, &f)?
            }
            CODE | CODEWS if self.vm.shell => {
                let p = self.proto(Class::Code)?;
                let o = self.make(Kind::Plain, p)?;
                let (code, scope) = if e.t == CODE { (e.v, None) } else { scope(e.v).map_or((e.v, None), |s| (s.0, Some(s.1))) };
                let c = self.str(&String::from_utf8_lossy(&code[4..code.len() - 1]))?;
                self.define(o, key::CODE, c, DATA)?;
                if let Some(d) = scope {
                    let own: Arc<[u8]> = d.into();
                    let v = self.bson(Src::Own(own), 0, d.len() as u32)?;
                    self.define(o, key::SCOPE, v, DATA)?;
                }
                Obj(o)
            }
            CODE | CODEWS => {
                // a scope is dropped, as the shell does
                let v = if e.t == CODE { e.v } else { scope(e.v).map_or(e.v, |s| s.0) };
                let s = String::from_utf8_lossy(&v[4..v.len() - 1]).into_owned();
                crate::scripts::js::code_value(self, &s)?
            }
            t => {
                let c = match t {
                    I64 => Class::NumberLong,
                    DEC => Class::NumberDecimal,
                    BIN => Class::BinData,
                    OID => Class::ObjectId,
                    TS => Class::Timestamp,
                    MINKEY => Class::MinKey,
                    MAXKEY => Class::MaxKey,
                    DBPTR => Class::DbPointer,
                    _ => Class::Code,
                };
                self.mongo(t, e.v.into(), c)?
            }
        })
    }
    pub fn mongo(&mut self, t: u8, b: Box<[u8]>, c: Class) -> R<Val> {
        if matches!(t, MINKEY | MAXKEY) {
            return Ok(Obj(self.ctor(c)?)); // there is one of each, and it makes itself
        }
        let p = self.proto(c)?;
        self.grow(b.len())?;
        Ok(Obj(self.make(Kind::Mongo(t, b), p)?))
    }
    /// Reads all fields of a document object, before it is changed or walked.
    pub fn fill(&mut self, o: Id) -> R<()> {
        let Kind::Bson(b) = &self.o(o).kind else { return Ok(()) };
        if b.full {
            return Ok(());
        }
        let d = self.bytes_of(b);
        let mut v = vec![];
        for e in iter(&d) {
            self.work(4)?;
            let k = self.key_from(&String::from_utf8_lossy(e.key));
            let val = match self.o(o).find(k) {
                Some(i) => self.o(o).props[i].val,
                None => self.load(o, &d, &e)?,
            };
            v.push(Prop { key: k, flags: DATA, val });
        }
        self.grow(v.len() * size_of::<Prop>())?;
        let ob = self.o_mut(o);
        ob.props = v;
        ob.find = None;
        ob.index();
        let Kind::Bson(b) = &mut ob.kind else { unreachable!() };
        b.full = true;
        Ok(())
    }
    /// Makes a property from the library's table.
    fn lazy_prop(&mut self, o: Id, k: Key) -> R<Option<Prop>> {
        // only names of the library can be in its tables
        if k.as_index().is_some() || !k.is_symbol() && k.0 as usize >= built_in().list.len() {
            return Ok(None);
        }
        let t = self.lazy[&o];
        let s = if k.is_symbol() {
            let Some(name) = SYMBOLS.get((k.0 & !SYM) as usize) else { return Ok(None) };
            t.iter().find(|s| s.name.strip_prefix("@@") == Some(name))
        } else {
            let name = built_in().list[k.0 as usize];
            t.iter().find(|s| s.name == name)
        };
        let Some(s) = s else { return Ok(None) };
        let p = js_lib::make(self, s, k, o == self.vm.global)?;
        self.keep(p.val);
        self.o_mut(o).push(p);
        Ok(Some(p))
    }
    /// All properties of an object of the library, for listing them.
    fn fill_lazy(&mut self, o: Id) -> R<()> {
        for s in self.lazy[&o].iter() {
            let k = match s.name.strip_prefix("@@") {
                Some(n) => well_known(SYMBOLS.iter().position(|x| *x == n).unwrap_or(0)),
                None => self.key_from(s.name),
            };
            if self.o(o).find(k).is_none() {
                self.lazy_prop(o, k)?;
            }
        }
        Ok(())
    }
    /// Functions get name, length and prototype when somebody asks.
    pub fn fn_props(&mut self, o: Id) -> R<()> {
        self.o_mut(o).flags |= FN_INIT;
        let (mut gener, mut proto, mut native) = (false, false, false);
        let (name, n) = match &self.o(o).kind {
            Kind::Func(c) => {
                let m = &self.mods[c.module as usize].m;
                let k = &m.codes[c.code as usize];
                proto = k.gener || !(k.arrow || k.method || k.is_async || k.ctor > 0);
                gener = k.gener;
                (k.name.map_or(String::new(), |n| m.names[n as usize].trim_start_matches('\0').to_string()), k.length)
            }
            Kind::Native(s, _) => {
                native = true;
                (s.name.replace("@@", "[Symbol."), s.argc as u32)
            }
            Kind::Bound(b) => {
                // it may be bound to another bound function, and so on
                let (mut f, mut args, mut links) = (b.0, b.2.len(), 1);
                while let Obj(o) = f
                    && let Kind::Bound(b) = &self.o(o).kind
                    && self.o(o).flags & FN_INIT == 0
                {
                    (f, args, links) = (b.0, args + b.2.len(), links + 1);
                }
                self.work(links)?;
                self.fits(6 * links)?;
                let (name, l) = (self.get(f, key::NAME)?, self.get(f, key::LENGTH)?);
                ("bound ".repeat(links) + &self.display(name)?, (self.to_number(l)? as usize).saturating_sub(args) as u32)
            }
            _ => return Ok(()),
        };
        let name = self.str(&name)?;
        if native {
            self.keep(name);
        } else if self.o(o).flags & KEEP != 0 {
            self.vm.rooted = true;
        }
        let ob = &mut self.vm.objs[o as usize];
        for (k, val) in [(key::LENGTH, Num(n as f64)), (key::NAME, name)] {
            if ob.find(k).is_none() {
                ob.push(Prop { key: k, flags: if native { 0 } else { CF }, val });
            }
        }
        if proto {
            let p = self.plain()?;
            if gener {
                let g = self.proto(Class::Generator)?;
                self.o_mut(p).proto = g;
            } else {
                self.o_mut(p).push(Prop { key: key::CONSTRUCTOR, flags: W | CF, val: Obj(o) });
            }
            self.o_mut(o).push(Prop { key: key::PROTOTYPE, flags: W, val: Obj(p) });
        }
        Ok(())
    }
    /// An object's own property.
    pub fn own(&mut self, o: Id, k: Key) -> R<Option<Prop>> {
        let ob = self.o(o);
        if let Some(i) = ob.find(k) {
            return Ok(Some(ob.props[i]).filter(|p| p.val != Hole)); // a hole: a global variable that was deleted
        }
        let some = |val, flags| Ok(Some(Prop { key: k, flags, val }));
        match &ob.kind {
            Kind::Plain if ob.flags & LAZY == 0 => return Ok(None),
            Kind::Array(a) => {
                let flags = if ob.flags & FROZEN != 0 { EN } else { DATA };
                if let Some(i) = k.as_index() {
                    return match a.get(i as usize) {
                        None | Some(Hole) => Ok(None),
                        Some(v) => some(*v, flags),
                    };
                }
                if k == key::LENGTH {
                    return some(Num(a.len() as f64), flags & W);
                }
            }
            Kind::Bson(_) => return Ok(self.field(o, k)?.map(|val| Prop { key: k, flags: DATA, val })),
            Kind::Func(_) | Kind::Native(..) | Kind::Bound(_) if ob.flags & FN_INIT == 0 && matches!(k, key::NAME | key::LENGTH | key::PROTOTYPE) => {
                self.fn_props(o)?;
                let ob = self.o(o);
                return Ok(ob.find(k).map(|i| ob.props[i]));
            }
            Kind::Boxed(Str(s)) => {
                let s = *s;
                if k == key::LENGTH {
                    return some(Num(self.len(s) as f64), 0);
                }
                if let Some(i) = k.as_index()
                    && (i as usize) < self.len(s)
                {
                    let c = self.slice(s, i as usize, i as usize + 1)?;
                    return some(c, EN);
                }
            }
            Kind::Regex(r) if k == key::LAST_INDEX => return some(Num(r.last), W),
            Kind::Mongo(TS, b) if matches!(k, key::T | key::I) => {
                let n = rd64(b);
                return some(Num(if k == key::T { n >> 32 } else { n & 0xFFFF_FFFF } as f64), EN);
            }
            _ => {}
        }
        if self.o(o).flags & LAZY != 0 { self.lazy_prop(o, k) } else { Ok(None) }
    }
    pub fn get(&mut self, v: Val, k: Key) -> R<Val> {
        let mut o = match v {
            Obj(o) => {
                // the common cases need no steps
                let ob = self.o(o);
                if let Some(i) = ob.find(k)
                    && ob.props[i].flags & ACC == 0
                    && ob.props[i].val != Hole
                {
                    return Ok(ob.props[i].val);
                }
                if let (Kind::Array(a), Some(i)) = (&ob.kind, k.as_index())
                    && let Some(v) = a.get(i as usize)
                    && *v != Hole
                {
                    return Ok(*v);
                }
                o
            }
            Str(s) => {
                if k == key::LENGTH {
                    return Ok(Num(self.len(s) as f64));
                }
                if let Some(i) = k.as_index() {
                    let i = i as usize;
                    return if i < self.len(s) { self.slice(s, i, i + 1) } else { Ok(Undef) };
                }
                self.proto(Class::String)?
            }
            Undef | Null => return self.no_prop(v, k),
            Num(_) => self.proto(Class::Number)?,
            Bool(_) => self.proto(Class::Boolean)?,
            Sym(_) => self.proto(Class::Symbol)?,
            Big(_) => self.proto(Class::BigInt)?,
            _ => 0,
        };
        let mut steps = 0;
        while o != 0 {
            if let Some(p) = self.own(o, k)? {
                if p.flags & ACC == 0 {
                    return Ok(p.val);
                }
                let Obj(pair) = p.val else { return Ok(Undef) };
                let Kind::Pair(g, _) = self.o(pair).kind else { return Ok(Undef) };
                return if g == Undef { Ok(Undef) } else { self.call(g, v, &[]) };
            }
            o = self.o(o).proto;
            steps += 1;
            if steps & 63 == 0 {
                self.work(64)?;
            }
        }
        if self.vm.open.0.is_empty() { Ok(Undef) } else { self.any_prop(v, k) }
    }
    /// A property that is nowhere, of an object that may have one of any name.
    #[cold]
    fn any_prop(&mut self, v: Val, k: Key) -> R<Val> {
        let mut o = if let Obj(o) = v { o } else { 0 };
        while o != 0 && !k.is_symbol() {
            if self.vm.open.0.contains(&o) {
                let name = self.key_val(k)?;
                return self.call(self.vm.open.1, Undef, &[v, name]);
            }
            o = self.o(o).proto;
        }
        Ok(Undef)
    }
    pub fn has(&mut self, mut o: Id, k: Key) -> R<bool> {
        while o != 0 {
            if self.own(o, k)?.is_some() {
                return Ok(true);
            }
            self.vm.ticks += 1;
            o = self.o(o).proto;
        }
        Ok(false)
    }
    /// Gives an object a property, whatever was there before.
    pub fn define(&mut self, o: Id, k: Key, val: Val, flags: u8) -> R<()> {
        self.fill(o)?;
        if self.o(o).flags & (KEEP | LAZY) != 0 {
            self.vm.rooted |= matches!(val, Obj(_) | Str(_) | Big(_));
            if self.o(o).flags & LAZY != 0 && self.o(o).find(k).is_none() {
                self.lazy_prop(o, k)?;
            }
        }
        if let Kind::Array(a) = &mut self.o_mut(o).kind
            && let Some(i) = k.as_index()
        {
            let (i, from, cap) = (i as usize, a.len(), a.capacity());
            if i < from {
                a[i] = val;
                return Ok(());
            }
            if i > from {
                let more = i + 1 - from;
                self.grow(more * size_of::<Val>())?;
                self.work(more / 8)?;
                let Kind::Array(a) = &mut self.o_mut(o).kind else { unreachable!() };
                a.resize(i, Hole);
                a.push(val);
            } else {
                a.push(val);
                let grown = a.capacity() - cap;
                if grown > 0 {
                    self.grow(grown * size_of::<Val>())?;
                }
            }
            return Ok(());
        }
        let ob = self.o_mut(o);
        match ob.find(k) {
            Some(i) => (ob.props[i].val, ob.props[i].flags) = (val, flags),
            None => {
                let cap = ob.props.capacity();
                ob.push(Prop { key: k, flags, val });
                let grown = ob.props.capacity() - cap;
                if grown > 0 {
                    self.grow(grown * (size_of::<Prop>() + 16))?;
                }
            }
        }
        Ok(())
    }
    /// An assignment that cannot be: an error in strict code, nothing elsewhere.
    fn refuse(&mut self, strict: bool, msg: impl FnOnce(&mut Self) -> String) -> R<()> {
        if strict {
            let m = msg(self);
            return self.type_error(m);
        }
        Ok(())
    }
    pub fn set(&mut self, v: Val, k: Key, val: Val, strict: bool) -> R<()> {
        if k == key::PROTO && matches!(v, Obj(o) if self.own(o, k)?.is_none()) {
            return js_lib::set_proto(self, v, val);
        }
        let Obj(o) = v else {
            if matches!(v, Undef | Null) {
                return self.no_prop(v, k);
            }
            let t = self.type_of(v);
            return self.refuse(strict, |s| format!("can't assign to property \"{}\" on {t}: not an object", s.key_str(k)));
        };
        // an own property that takes any value
        let ob = &mut self.vm.objs[o as usize];
        if ob.flags & (KEEP | FROZEN) == 0 {
            if let Some(i) = ob.find(k) {
                if ob.props[i].flags & (ACC | W) == W && !matches!(&ob.kind, Kind::Bson(b) if !b.full) {
                    ob.props[i].val = val;
                    return Ok(());
                }
            } else if let (Kind::Array(a), Some(i)) = (&mut ob.kind, k.as_index())
                && let Some(x) = a.get_mut(i as usize)
            {
                *x = val;
                return Ok(());
            }
        }
        let mut at = o;
        while at != 0 {
            if let Some(p) = self.own(at, k)? {
                if p.flags & ACC != 0 {
                    let Obj(pair) = p.val else { return Ok(()) };
                    let Kind::Pair(_, s) = self.o(pair).kind else { return Ok(()) };
                    if s == Undef {
                        return self.refuse(strict, |s| format!("setting getter-only property \"{}\"", s.key_str(k)));
                    }
                    self.call(s, v, &[val])?;
                    return Ok(());
                }
                if p.flags & W == 0 {
                    // MongoDB's documents say this in another way
                    if at == o && matches!(self.o(o).kind, Kind::Bson(_)) {
                        let n = self.key_str(k);
                        return self.type_error(format!("can't redefine non-configurable property \"{n}\""));
                    }
                    return self.refuse(strict, |s| if k.as_index().is_some() { format!("{} is read-only", s.key_str(k)) } else { format!("\"{}\" is read-only", s.key_str(k)) });
                }
                if at == o {
                    if k == key::LENGTH && matches!(self.o(o).kind, Kind::Array(_)) {
                        return self.set_length(o, val);
                    }
                    if k == key::LAST_INDEX && matches!(self.o(o).kind, Kind::Regex(_)) {
                        let n = self.to_number(val)?;
                        let Kind::Regex(r) = &mut self.o_mut(o).kind else { unreachable!() };
                        r.last = n;
                        return Ok(());
                    }
                    return self.define(o, k, val, p.flags);
                }
                break; // a new property hides it
            }
            at = self.o(at).proto;
        }
        if self.o(o).flags & FIXED != 0 && o != self.global {
            return self.refuse(strict, |s| {
                let c = s.class_name(o);
                format!("can't define property \"{}\": {c} is not extensible", s.key_str(k))
            });
        }
        self.define(o, k, val, DATA)
    }
    pub fn set_length(&mut self, o: Id, v: Val) -> R<()> {
        let n = self.to_number(v)?;
        if n < 0.0 || n > u32::MAX as f64 || n.fract() != 0.0 {
            return self.range_error("invalid array length");
        }
        let n = n as usize;
        let Kind::Array(a) = &mut self.o_mut(o).kind else { return Ok(()) };
        if n > a.len() {
            let more = n - a.len();
            self.grow(more.saturating_mul(size_of::<Val>()))?;
            self.work(more / 8)?;
            let Kind::Array(a) = &mut self.o_mut(o).kind else { unreachable!() };
            a.resize(n, Hole);
        } else {
            a.truncate(n);
        }
        Ok(())
    }
    pub fn delete(&mut self, o: Id, k: Key) -> R<bool> {
        self.fill(o)?;
        let Some(p) = self.own(o, k)? else { return Ok(true) };
        if p.flags & CF == 0 {
            return Ok(false);
        }
        let hide = self.o(o).flags & LAZY != 0;
        let ob = self.o_mut(o);
        if let Some(i) = ob.find(k) {
            if hide {
                // the library's table must not bring it back
                ob.props[i] = Prop { key: k, flags: CF, val: Hole };
            } else {
                ob.remove(i);
            }
        } else if let (Kind::Array(a), Some(i)) = (&mut ob.kind, k.as_index())
            && let Some(x) = a.get_mut(i as usize)
        {
            *x = Hole;
        }
        Ok(true)
    }
    /// Names of an object's own properties, in the order scripts see them.
    pub fn keys(&mut self, o: Id, all: bool, symbols: bool) -> R<Vec<Key>> {
        self.fill(o)?;
        if self.o(o).flags & LAZY != 0 {
            self.fill_lazy(o)?;
        }
        if all && matches!(self.o(o).kind, Kind::Func(_) | Kind::Native(..) | Kind::Bound(_)) && self.o(o).flags & FN_INIT == 0 {
            self.fn_props(o)?;
        }
        let ob = &self.vm.objs[o as usize];
        let mut v: Vec<Key> = vec![];
        let mut extra = vec![];
        match &ob.kind {
            Kind::Array(a) => {
                v.extend(a.iter().enumerate().filter(|x| *x.1 != Hole).map(|x| Key::index(x.0 as u32)));
                if all {
                    extra.push(key::LENGTH);
                }
            }
            Kind::Boxed(Str(s)) => {
                self.fits(self.len(*s) * size_of::<Key>())?;
                v.extend((0..self.len(*s) as u32).map(Key::index));
                if all {
                    extra.push(key::LENGTH);
                }
            }
            Kind::Mongo(TS, _) => v.extend([key::T, key::I]),
            Kind::Regex(_) if all => v.push(key::LAST_INDEX),
            _ => {}
        }
        let names = ob.props.iter().filter(|p| (all || p.flags & EN != 0) && p.val != Hole);
        if matches!(ob.kind, Kind::Bson(_)) {
            v.extend(names.map(|p| p.key));
        } else {
            let mut nums: Vec<Key> = names.clone().map(|p| p.key).filter(|k| k.as_index().is_some()).collect();
            nums.sort_unstable_by_key(|k| k.0);
            v.extend(nums);
            v.extend(extra);
            v.extend(names.clone().map(|p| p.key).filter(|k| k.as_index().is_none() && !k.is_symbol()));
            if symbols {
                v.extend(names.map(|p| p.key).filter(|k| k.is_symbol()));
            }
        }
        // private names of classes are nobody's business
        v.retain(|k| k.as_index().is_some() || k.is_symbol() || (k.0 as usize) < built_in().list.len() || !self.is_private(*k));
        self.work(v.len())?;
        Ok(v)
    }
    fn is_private(&self, k: Key) -> bool {
        matches!(&self.names[k.0 as usize - built_in().list.len()], Text::A(b) if b.starts_with(b"\0#"))
    }
    pub fn class_name(&self, o: Id) -> &'static str {
        if self.o(o).flags & DBREF != 0 {
            return "DBRef";
        }
        match &self.o(o).kind {
            Kind::Array(_) => "Array",
            Kind::Args => "Arguments",
            Kind::Func(_) | Kind::Native(..) | Kind::Bound(_) => "Function",
            Kind::Date(_) => "Date",
            Kind::Regex(_) => "RegExp",
            Kind::Map(_) => "Map",
            Kind::Set(_) => "Set",
            Kind::Error(_) => "Error",
            Kind::Gen(_) => "Generator",
            Kind::Boxed(Str(_)) => "String",
            Kind::Boxed(Num(_)) => "Number",
            Kind::Boxed(Bool(_)) => "Boolean",
            Kind::Boxed(Sym(_)) => "Symbol",
            Kind::Boxed(Big(_)) => "BigInt",
            Kind::Bson(_) => "BSON",
            Kind::Mongo(t, _) => match *t {
                I32 => "NumberInt",
                I64 => "NumberLong",
                DEC => "NumberDecimal",
                BIN => "BinData",
                OID => "ObjectId",
                TS => "Timestamp",
                DBPTR => "DBPointer",
                _ => "Code",
            },
            _ => "Object",
        }
    }
    pub fn callable(&self, v: Val) -> bool {
        matches!(v, Obj(o) if matches!(self.o(o).kind, Kind::Func(_) | Kind::Native(..) | Kind::Bound(_)))
    }
    pub fn is_array(&self, v: Val) -> bool {
        matches!(v, Obj(o) if matches!(self.o(o).kind, Kind::Array(_)))
    }
    pub fn fn_text(&self, o: Id) -> String {
        match &self.o(o).kind {
            Kind::Func(c) => {
                let m = &self.mods[c.module as usize].m;
                let (a, b) = m.codes[c.code as usize].src;
                m.src[a as usize..b as usize].to_string()
            }
            Kind::Native(s, _) => format!("function {}() {{\n    [native code]\n}}", s.name.trim_start_matches("@@")),
            _ => "function() {\n    [native code]\n}".into(),
        }
    }
}
