//! Strings, which are put together only when somebody looks at them.
use crate::scripts::library::Class;
use crate::scripts::parse::tree::Text;
use crate::scripts::vm::value::Id;
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::{Js, MAX_STR, R};

pub enum Chars {
    Flat(Text),
    /// Two strings one after the other, put together only when somebody looks.
    Cat(Id, Id, u32),
}
pub(super) struct StrSlot {
    pub(super) s: Chars,
    pub(super) keep: bool,
    pub(super) mark: bool,
}
impl<'a> Js<'a> {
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
    /// Something goes through n letters in one instruction. Short text costs no more than the instruction, which is counted.
    #[inline]
    pub fn goes_through(&mut self, n: usize) -> R<()> {
        if n < 64 { Ok(()) } else { self.work(n / 16) }
    }
    /// The same before the text of a string is looked at, by whatever part of the library does that for one after the other: each may be in
    /// pieces still, which take next to nothing, and has to have room once it is put together.
    pub fn reads(&mut self, s: Id) -> R<()> {
        let n = self.len(s);
        if n < 64 {
            return Ok(());
        }
        self.vm.fits(if let Chars::Cat(..) = self.strs[s as usize].s { 2 * n } else { 0 })?;
        self.work(n / 16)
    }
    /// The text of a string to keep or to look at while the Vm goes on.
    pub fn copy_of(&mut self, s: Id) -> R<Text> {
        self.reads(s)?;
        self.vm.fits(2 * self.len(s))?;
        Ok(self.flat(s).clone())
    }
    pub fn string(&mut self, s: Id) -> R<String> {
        self.reads(s)?;
        Ok(self.flat(s).string())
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
        if let Chars::Cat(..) = self.strs[s as usize].s {
            self.reads(s)?;
        }
        let n = to.saturating_sub(from);
        self.vm.fits(2 * n)?;
        let t = match self.flat(s) {
            Text::A(b) => Text::A(b[from..to.max(from)].into()),
            Text::W(b) => Text::wide(b[from..to.max(from)].to_vec()),
        };
        Ok(Str(self.text(t)?))
    }
    pub fn same_text(&mut self, a: Id, b: Id) -> R<bool> {
        if a == b {
            return Ok(true);
        }
        if self.len(a) != self.len(b) {
            return Ok(false);
        }
        self.reads(a)?;
        self.flat(a);
        self.reads(b)?;
        self.flat(b);
        Ok(self.peek(a) == self.peek(b))
    }
    pub fn cmp_text(&mut self, a: Id, b: Id) -> R<std::cmp::Ordering> {
        self.goes_through(self.len(a).min(self.len(b)))?;
        for s in [a, b] {
            if let Chars::Cat(..) = self.strs[s as usize].s {
                self.reads(s)?;
                self.flat(s);
            }
        }
        Ok(match (self.peek(a), self.peek(b)) {
            (Text::A(p), Text::A(q)) => p.cmp(q),
            (p, q) => (0..p.len()).map(|i| p.at(i)).cmp((0..q.len()).map(|i| q.at(i))),
        })
    }
}
