//! Names of properties, as numbers.
use crate::scripts::library;
use crate::scripts::parse::tree::Text;
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::{MAX_HEAP, R, Vm};
use std::collections::HashMap;
use std::sync::OnceLock;

/// The name of a property: an array index, or a number in the list of names or of symbols.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Key(pub u32);
pub(super) const INDEX: u32 = 1 << 31;
pub(super) const SYM: u32 = 1 << 30;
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
pub(super) struct Names {
    pub(super) list: Vec<&'static str>,
    find: HashMap<&'static str, u32>,
}
pub(super) fn built_in() -> &'static Names {
    static N: OnceLock<Names> = OnceLock::new();
    N.get_or_init(|| {
        let mut n = Names { list: vec![], find: HashMap::new() };
        for s in KEYS.iter().copied().chain(library::all_names()) {
            if !n.find.contains_key(s) {
                n.find.insert(s, n.list.len() as u32);
                n.list.push(s);
            }
        }
        n
    })
}
impl Vm {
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
