//! What JavaScript values are and where they live. Everything a script makes is held by number in the lists of one Vm, so
//! cycles need no care: what cannot be reached is swept, and nearly all of it goes at the end of a call.
use crate::base::err::{Err, INTERRUPTED};
use crate::base::threads;
use crate::base::work::{self, Mem};
use crate::scripts::compile::code::Module;
use crate::scripts::library::regexp::Subject;
use crate::scripts::library::{Class, Spec};
use crate::scripts::parse::tree::Text;
use crate::scripts::run::Frame;
use crate::scripts::vm::heap::Slots;
use crate::scripts::vm::name::{Key, SYMBOLS, key};
use crate::scripts::vm::text::StrSlot;
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{CF, DATA, FIXED, Id, KEEP, Kind, Obj, Prop, Trace, W};
use crate::types::bson::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod convert;
mod heap;
pub mod name;
mod object;
mod property;
mod text;
pub mod value;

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
    pub regexes: HashMap<(Box<str>, Box<str>), Arc<crate::regexes::Regex>>,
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
}

impl<'a> Js<'a> {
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
                let s = self.string(s).unwrap_or_default();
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
        self.string(s)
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
    /// To be asked by whatever part of the library calls itself, each time: how deep it may go has to be counted for everything that is
    /// under way together, as a script that one of them calls can start the next.
    #[inline]
    pub fn deeper(&mut self) -> R<()> {
        if threads::deep() { self.throw(Class::InternalError, "too much recursion") } else { Ok(()) }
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
}
