//! Runs compiled JavaScript: calls, iteration, generators and the instruction loop. Script functions calling each other
//! use no stack of the thread; only library functions that call scripts do, and how deep those go is limited.
use crate::scripts::compile::code::Code;
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{Args, Id};
use crate::scripts::vm::{Js, Loaded};

mod call;
mod iterate;
mod objects;
mod place;
mod steps;

/// A function at work.
#[derive(Clone, Debug)]
pub struct Frame {
    pub func: Id,
    pub module: u32,
    pub code: u32,
    /// Where its variables start on the stack, and where everything of the call starts.
    pub base: usize,
    pub bottom: usize,
    pub pc: usize,
    pub this: Val,
    pub target: Val,
    /// The generator it is the body of.
    pub gener: Id,
}
/// Calls inside calls of script functions.
const MAX_FRAMES: usize = 20_000;
/// Values on the stack.
const MAX_STACK: usize = 2 << 20;
/// Library functions inside script functions inside library functions. Most take little of the thread's stack; those that take much end
/// before this, by `threads::deep`.
const MAX_NEST: u32 = 1000;
#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Next,
    Throw,
    Return,
}

impl Args {
    #[inline]
    pub fn at(&self, js: &Js, i: usize) -> Val {
        if i < self.1 { js.vm.stack[self.0 + i] } else { Undef }
    }
    pub fn from(&self, js: &Js, i: usize) -> Vec<Val> {
        js.vm.stack[self.0 + i.min(self.1)..self.0 + self.1].to_vec()
    }
}
fn code(m: &Loaded, i: u32) -> &Code {
    &m.m.codes[i as usize]
}
