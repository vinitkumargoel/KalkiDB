//! Properties of objects: finding, setting, deleting and listing them.
use crate::scripts::library::{Class, object};
use crate::scripts::parse::tree::Text;
use crate::scripts::vm::name::{Key, built_in, key};
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{ACC, CF, DATA, DBREF, EN, FIXED, FN_INIT, FROZEN, Id, KEEP, Kind, LAZY, Prop, W};
use crate::scripts::vm::{Js, R};
use crate::types::bson::*;

impl<'a> Js<'a> {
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
            return object::set_proto(self, v, val);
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
