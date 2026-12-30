//! What the machine runs: instructions, and the sets of characters they look into.
use crate::regexes::tree::{At, How, Verb};
use crate::types::unicode::{self as uni, Points};

/// One character again and again.
#[derive(Debug, Clone, Copy)]
pub(super) struct Star {
    pub(super) one: One,
    pub(super) min: u32,
    pub(super) max: u32,
    pub(super) how: How,
    /// The byte that has to follow, when there is only one that can.
    pub(super) next: Option<u8>,
}
/// Instructions of the machine. A u32 names an instruction, a set or a register.
#[derive(Debug, Clone)]
pub(super) enum Inst {
    Byte(u8),
    Two(u8, u8),
    Lit(Box<[u8]>),
    One(One),
    Star(Star),
    Is(At),
    Newline,
    Cluster,
    Jump(u32),
    /// Tries the first, later the second.
    Split(u32, u32),
    /// Tries what follows, later the other alternative.
    Or(u32),
    /// Marks where the alternatives begin, for (*THEN).
    Alts(u32),
    Set(u32, u32),
    Here(u32),
    Close(u32, u32),
    /// Top of a counted loop: registers count and position, limits, exit.
    Loop {
        r: u32,
        min: u32,
        max: u32,
        how: How,
        out: u32,
    },
    /// Its end: leaves after an empty round.
    Again {
        r: u32,
        min: u32,
        top: u32,
    },
    /// Keeps the height of the stack in r and the position after it. The other way out waits below.
    Look {
        r: u32,
        other: Option<u32>,
        neg: bool,
    },
    LookEnd(u32, bool),
    /// The inside of a negative look matched: go there, or fail.
    NegEnd(u32, Option<u32>),
    Atomic(u32),
    AtomicEnd(u32),
    /// What was taken since the position in the register has to be one script's.
    Script(u32),
    Behind(u32),
    Back(Box<[usize]>, bool),
    IfSet(Box<[usize]>, u32),
    IfCall(Option<Box<[usize]>>, u32),
    Call(u32, u32),
    /// End of a group that is called somewhere.
    Return(u32),
    Verb(Verb),
    Then(u32),
    Accept,
    Done,
}
/// What takes one character.
#[derive(Debug, Clone, Copy)]
pub(super) enum One {
    Byte(u8),
    Two(u8, u8),
    Char(char),
    Any,
    Line,
    Set(u32),
}
#[derive(Debug, Clone)]
pub(super) struct Set {
    pub(super) low: [u64; 2],
    pub(super) all: Points,
}
impl Set {
    #[inline]
    pub(super) fn has(&self, c: char) -> bool {
        let c = c as u32;
        if c < 128 { self.low[c as usize >> 6] >> (c & 63) & 1 == 1 } else { uni::has(&self.all, c) }
    }
}
