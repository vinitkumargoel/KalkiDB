//! What values of scripts are.
use crate::scripts::library::{Class, Spec};
use crate::scripts::parse::tree::Text;
use crate::scripts::run::Frame;
use crate::scripts::vm::name::{INDEX, Key};
use crate::scripts::vm::{Js, R};
use Val::*;
use std::collections::HashMap;
use std::sync::Arc;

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
    pub re: Arc<crate::regexes::Regex>,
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
pub(super) const MARK: u8 = 4;
pub const LAZY: u8 = 8; // has properties in a table of the library
pub const FROZEN: u8 = 16; // an array whose items cannot change
pub(super) const FN_INIT: u8 = 32; // name, length and prototype have been made
pub(super) const FREE: u8 = 64;
pub const DBREF: u8 = 128;
pub struct Obj {
    pub proto: Id,
    pub flags: u8,
    pub kind: Kind,
    pub props: Vec<Prop>,
    pub(super) find: Option<Box<Index>>,
}
/// Where the properties of an object with many are.
pub(super) struct Index {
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
    pub(super) fn index(&mut self) {
        if self.find.as_ref().is_some_and(|f| f.gaps > 0) {
            self.props.retain(|p| p.key != GAP);
        }
        self.find = (self.props.len() > 12).then(|| Box::new(Index { at: self.props.iter().enumerate().rev().map(|(i, p)| (p.key, i as u32)).collect(), gaps: 0 }));
    }
    pub(super) fn remove(&mut self, i: usize) {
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
