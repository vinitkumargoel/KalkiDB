//! Where a script is, for messages and traces.
use crate::scripts::compile::code::{Code, Module};
use crate::scripts::library::Class;
use crate::scripts::run::code;
use crate::scripts::vm::value::{Trace, Val};
use crate::scripts::vm::{Js, R};

impl<'a> Js<'a> {
    fn place_of(m: &Module, c: &Code, pc: usize) -> (u32, u32) {
        let i = c.pos.partition_point(|p| (p.0 as usize) < pc.max(1));
        let at = c.pos.get(i.wrapping_sub(1)).map_or(0, |p| p.1) as usize;
        let before = &m.src.as_bytes()[..at.min(m.src.len())];
        let line = before.iter().filter(|b| **b == b'\n').count();
        let col = before.iter().rev().take_while(|b| **b != b'\n').count();
        // MongoDB puts a parenthesis in front of the source
        (line as u32 + 1, col as u32 + 1 + (line == 0) as u32)
    }
    /// The line and column being run.
    pub fn place(&self) -> (u32, u32) {
        let last = self.vm.frames.len().wrapping_sub(1);
        for (i, f) in self.vm.frames.iter().enumerate().rev() {
            let m = &self.vm.mods[f.module as usize];
            if !m.m.hidden {
                return Self::place_of(&m.m, code(m, f.code), if i == last { self.vm.pc } else { f.pc });
            }
        }
        (0, 0)
    }
    /// Where an error comes from. Scripts can fail and go on for ever, so this counts as work.
    pub fn trace(&mut self, code_no: i32) -> Trace {
        let mut t = Trace { code: code_no, ..Default::default() };
        let mut n = 0;
        let last = self.vm.frames.len().wrapping_sub(1);
        for (i, f) in self.vm.frames.iter().enumerate().rev() {
            n += 1;
            let m = &self.vm.mods[f.module as usize];
            if m.m.hidden {
                continue;
            }
            let c = code(m, f.code);
            let (line, col) = Self::place_of(&m.m, c, if i == last { self.vm.pc } else { f.pc });
            if t.stack.is_empty() {
                (t.line, t.col) = (line, col);
            }
            n += 100 + m.m.src.len() / 32;
            t.stack.push_str(&format!("{}@wasm:function:{line}:{col}\n", c.path));
            if last - i >= 127 {
                break;
            }
        }
        self.vm.ticks = self.vm.ticks.saturating_add(n as u32);
        t
    }
    /// What the current instruction works on, in words.
    pub fn about(&self) -> String {
        if self.vm.quiet {
            return String::new();
        }
        let Some(f) = self.vm.frames.last() else { return String::new() };
        let c = code(&self.vm.mods[f.module as usize], f.code);
        let at = self.vm.pc.wrapping_sub(1) as u32;
        match c.desc.binary_search_by_key(&at, |d| d.0) {
            Ok(i) => c.desc[i].1.to_string(),
            Err(_) => String::new(),
        }
    }
    pub(super) fn name_it(&mut self, v: Val) -> String {
        let a = self.about();
        if a.is_empty() { self.show(v) } else { a }
    }
    pub(super) fn too_deep<T>(&mut self) -> R<T> {
        self.throw(Class::InternalError, "too much recursion")
    }
}
