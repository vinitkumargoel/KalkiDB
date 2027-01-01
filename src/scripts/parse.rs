//! JavaScript source to a syntax tree. Names are numbers into the program's name table; which variables inner functions
//! may use is collected on the way, so that the compiler can place variables without another walk.
use crate::scripts::parse::lex::Token;
use crate::scripts::parse::tree::{Fun, Name, Node, Stmt};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

mod arrow;
mod expression;
pub mod lex;
mod object;
pub mod pattern;
mod statement;
pub mod tree;

/// What is wrong with a program, and where.
#[derive(Debug, Clone)]
pub struct Bad {
    pub msg: String,
    pub pos: u32,
}
type R<X> = Result<X, Bad>;

pub const NAMES: &[&str] = &["", "arguments", "eval", "undefined", "constructor", "prototype", "default", "raw", "obj", "__proto__", "static"];
pub const ARGUMENTS: Name = 1;
pub const UNDEFINED: Name = 3;
pub const CONSTRUCTOR: Name = 4;
pub const OBJ: Name = 8;

pub struct Parser<'a> {
    s: &'a [u8],
    src: &'a str,
    i: usize,
    /// The token being looked at, where it starts, where the one before ended, and whether a line ended between them.
    t: Token,
    at: u32,
    end: u32,
    nl: bool,
    pub names: Vec<Box<str>>,
    pub find: HashMap<Box<str>, Name>,
    funs: Vec<Ctx>,
    depth: u32,
    /// How deep the tree of the expression being read reaches, counted like `depth`.
    low: u32,
    /// Part of the library, which is read whatever the command that needs it may still do.
    hidden: bool,
    /// A line of the shell, where `await` may stand anywhere: everything has been waited for already.
    pub shell: bool,
    /// The names used by the functions read so far, for an arrow whose parameters held one.
    captured: Vec<Name>,
    /// Where the last token that is not a semicolon ended.
    pub solid: usize,
    /// How many tokens there have been, and where the furthest of them starts: some are read again.
    count: usize,
    far: usize,
}
/// How many tokens a program may have, and what each can take as a tree and as instructions. All of them together stay within what a
/// script may hold.
pub const MOST_TOKENS: usize = crate::scripts::vm::MAX_HEAP / TOKEN;
pub const TOKEN: usize = 200;
/// What is wrong with a program that has more.
pub const TOO_LONG: &str = "out of memory";
#[derive(Default)]
struct Ctx {
    vars: Vec<Name>,
    refs: Vec<Name>,
    inner: HashSet<Name>,
    strict: bool,
    gener: bool,
    is_async: bool,
    program: bool,
    /// How long `captured` was when this function began.
    seen: usize,
}
/// How deeply syntax may nest. The compiler and the drop of the tree recurse as deeply as the parser.
const MAX_DEPTH: u32 = 1200;
const RESERVED: &[&str] = &[
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "new",
    "null",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
];

impl<'a> Parser<'a> {
    pub fn new(src: &'a str) -> R<Parser<'a>> {
        Parser::of(src, false)
    }
    pub fn of(src: &'a str, hidden: bool) -> R<Parser<'a>> {
        let mut p = Parser {
            s: src.as_bytes(),
            src,
            i: 0,
            t: Token::Eof,
            at: 0,
            end: 0,
            nl: false,
            names: vec![],
            find: HashMap::new(),
            funs: vec![],
            captured: vec![],
            solid: 0,
            depth: 0,
            low: 0,
            hidden,
            shell: false,
            count: 0,
            far: 0,
        };
        for n in NAMES {
            p.name(n);
        }
        p.next()?;
        Ok(p)
    }
    fn name(&mut self, s: &str) -> Name {
        if let Some(&n) = self.find.get(s) {
            return n;
        }
        self.names.push(s.into());
        self.find.insert(s.into(), self.names.len() as u32 - 1);
        self.names.len() as u32 - 1
    }
    fn text(&self, n: Name) -> &str {
        &self.names[n as usize]
    }
    fn fail<X>(&self, msg: impl Into<String>) -> R<X> {
        Err(Bad { msg: msg.into(), pos: self.at })
    }
    fn strict(&self) -> bool {
        self.funs.last().is_some_and(|f| f.strict)
    }

    // ---- helpers ----

    fn is(&self, p: &str) -> bool {
        matches!(&self.t, Token::P(q) if *q == p)
    }
    fn is_word(&self, w: &str) -> bool {
        matches!(self.t, Token::Id(n, true) if self.text(n) == w)
    }
    /// Passes a punctuator over if it is there.
    fn eat(&mut self, p: &str) -> R<bool> {
        if !self.is(p) {
            return Ok(false);
        }
        self.next()?;
        Ok(true)
    }
    fn eat_word(&mut self, w: &str) -> R<bool> {
        if !self.is_word(w) {
            return Ok(false);
        }
        self.next()?;
        Ok(true)
    }
    /// The token as messages name it.
    fn show(&self) -> String {
        match &self.t {
            Token::Eof => "end of script".into(),
            Token::Id(n, _) if RESERVED.contains(&self.text(*n)) => format!("keyword '{}'", self.text(*n)),
            Token::Id(..) => "identifier".into(),
            Token::Private(_) => "private identifier".into(),
            Token::P(p) => format!("'{p}'"),
            Token::Num(_) => "numeric literal".into(),
            Token::Big(_) => "bigint literal".into(),
            Token::Str(_) => "string literal".into(),
            Token::Tpl(..) => "template string".into(),
            Token::Regex(..) => "regular expression literal".into(),
        }
    }
    fn want(&mut self, p: &str, msg: &str) -> R<()> {
        if self.eat(p)? { Ok(()) } else { self.fail(if msg.is_empty() { format!("unexpected token: {}", self.show()) } else { msg.into() }) }
    }
    fn semi(&mut self) -> R<()> {
        if self.eat(";")? || self.is("}") || self.t == Token::Eof || self.nl { Ok(()) } else { self.fail(format!("unexpected token: {}", self.show())) }
    }
    fn deeper(&mut self) -> R<()> {
        self.depth += 1;
        self.low = self.low.max(self.depth);
        if self.depth > MAX_DEPTH { self.fail("too much recursion") } else { Ok(()) }
    }
    /// What has been read of an expression goes one level down, below what follows it.
    fn wrap(&mut self) -> R<()> {
        self.low += 1;
        if self.low > MAX_DEPTH { self.fail("too much recursion") } else { Ok(()) }
    }
    fn used(&mut self, n: Name) {
        self.funs.last_mut().unwrap().refs.push(n);
    }
    /// The name being declared here.
    fn binding(&mut self) -> R<Name> {
        match self.t {
            Token::Id(n, _) if !RESERVED.contains(&self.text(n)) => {
                self.next()?;
                Ok(n)
            }
            _ => self.fail(format!("missing variable name, got {}", self.show())),
        }
    }

    // ---- programs, functions and statements ----

    /// A whole program as the body of a function without parameters.
    pub fn program(&mut self) -> R<Fun> {
        self.funs.push(Ctx { seen: self.captured.len(), program: true, ..Default::default() });
        let mut body = vec![];
        self.directives()?;
        while self.t != Token::Eof {
            if self.is("}") {
                return self.fail("unexpected garbage after script, starting with '}'");
            }
            body.push(self.stmt()?);
        }
        Ok(self.close(Fun { body, ..Default::default() }))
    }
    /// One expression that is all of the source.
    pub fn whole(&mut self) -> R<(Node, Fun)> {
        self.funs.push(Ctx { seen: self.captured.len(), ..Default::default() });
        let e = self.expr(true)?;
        if self.t != Token::Eof {
            return self.fail(if self.is(")") { "unexpected token: ')'" } else { "missing ) in parenthetical" });
        }
        Ok((e, self.close(Fun::default())))
    }
    fn close(&mut self, mut f: Fun) -> Fun {
        let c = self.funs.pop().unwrap();
        f.vars = c.vars;
        f.refs = c.refs.into_iter().collect();
        f.inner = c.inner;
        f.strict = c.strict;
        if let Some(up) = self.funs.last_mut() {
            up.inner.extend(f.refs.iter().chain(&f.inner));
            // what the functions inside this one added is all in here, so each name is listed once
            self.captured.truncate(c.seen);
            self.captured.extend(f.refs.union(&f.inner));
        }
        f
    }
    fn directives(&mut self) -> R<()> {
        let save = (self.i, self.t.clone(), self.at, self.end, self.nl);
        while let Token::Str(_) = &self.t {
            let raw = &self.src[self.at as usize + 1..self.i - 1];
            let strict = raw == "use strict";
            self.next()?;
            if !(self.is(";") || self.is("}") || self.t == Token::Eof || self.nl) {
                break;
            }
            self.eat(";")?;
            if strict {
                self.funs.last_mut().unwrap().strict = true;
            }
        }
        (self.i, self.t, self.at, self.end, self.nl) = save;
        Ok(())
    }
    /// Parameters and body; the name has been read. `from` is where the function's text starts.
    fn function(&mut self, mut f: Fun, from: u32) -> R<Rc<Fun>> {
        self.deeper()?;
        let strict = self.strict() || f.ctor > 0;
        self.funs.push(Ctx { seen: self.captured.len(), strict, gener: f.gener, is_async: f.is_async, ..Default::default() });
        if !self.is("(") {
            return self.fail("missing ( before formal parameters");
        }
        self.next()?;
        while !self.is(")") {
            if self.t == Token::Eof {
                return self.fail(if f.params.is_empty() { "missing { before function body" } else { "missing formal parameter" });
            }
            if self.eat("...")? {
                f.rest = Some(self.pattern()?);
                if !self.is(")") {
                    return self.fail("parameter after rest parameter");
                }
                break;
            }
            let p = self.pattern()?;
            let d = if self.eat("=")? { Some(self.assign(true)?) } else { None };
            f.params.push((p, d));
            if !self.is(")") {
                self.want(",", "missing ) after formal parameters")?;
            }
        }
        self.next()?;
        if !self.is("{") {
            return self.fail("missing { before function body");
        }
        f.body = self.body()?;
        f.src = (from, self.end);
        self.depth -= 1;
        Ok(Rc::new(self.close(f)))
    }
    /// A function's body in braces.
    fn body(&mut self) -> R<Vec<Stmt>> {
        self.next()?;
        self.directives()?;
        let mut v = vec![];
        while !self.is("}") {
            if self.t == Token::Eof {
                return self.fail("missing } after function body");
            }
            v.push(self.stmt()?);
        }
        self.next()?;
        Ok(v)
    }
}
