//! Objects: those of the library, whose parts are made when they are asked for, and documents, which are read field by field.
use crate::scripts::library::{self, Class, Spec, regexp};
use crate::scripts::parse::tree::Text;
use crate::scripts::program;
use crate::scripts::vm::name::{Key, SYM, SYMBOLS, built_in, key, well_known};
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{Bson, Bytes, CF, DATA, DBREF, FIXED, FN_INIT, Id, KEEP, Kind, LAZY, Obj, Prop, Src, W};
use crate::scripts::vm::{Js, R};
use crate::types::bson::*;
use std::sync::Arc;

impl<'a> Js<'a> {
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
        let d = library::def(c);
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
        let d = library::def(c);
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
    pub(super) fn field(&mut self, o: Id, k: Key) -> R<Option<Val>> {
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
                regexp::new_regex(self, &s, &f)?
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
                program::code_value(self, &s)?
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
    pub(super) fn lazy_prop(&mut self, o: Id, k: Key) -> R<Option<Prop>> {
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
        let p = library::make(self, s, k, o == self.vm.global)?;
        self.keep(p.val);
        self.o_mut(o).push(p);
        Ok(Some(p))
    }
    /// All properties of an object of the library, for listing them.
    pub(super) fn fill_lazy(&mut self, o: Id) -> R<()> {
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
            // these are values too, and no other value of BSON has a name and a length
            Kind::Native(_, Some(Class::MinKey | Class::MaxKey)) => return Ok(()),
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
}
