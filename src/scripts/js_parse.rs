//! JavaScript source to a syntax tree. Names are numbers into the program's name table; which variables inner functions
//! may use is collected on the way, so that the compiler can place variables without another walk.
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use lex::comment;

#[path = "js_lex.rs"]
mod lex;
#[path = "js_tree.rs"]
mod tree;
pub use tree::*;

#[derive(Debug, Clone, PartialEq)]
enum T {
    Eof,
    /// Also keywords; true when written without escapes.
    Id(Name, bool),
    Private(Name),
    P(&'static str),
    Num(f64),
    Big(Box<str>),
    Str(Text),
    /// The start or the middle of a template: text as meant, as written, and whether it ends here.
    Tpl(Option<Text>, Text, bool),
    Regex(Box<str>, Box<str>),
}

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
    t: T,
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
}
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
const PUNCT: &[&str] = &[
    ">>>=", "...", "===", "!==", "**=", "<<=", ">>=", ">>>", "&&=", "||=", "??=", "=>", "==", "!=", "<=", ">=", "&&", "||", "??", "?.", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<", ">>", "**", "{",
    "}", "(", ")", "[", "]", ";", ",", "<", ">", "+", "-", "*", "/", "%", "&", "|", "^", "!", "~", "?", ":", "=", ".", "@",
];

fn id_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c == '$' || !c.is_ascii() && c.is_alphabetic()
}
fn id_part(c: char) -> bool {
    id_start(c) || c.is_ascii_digit() || !c.is_ascii() && (c.is_alphanumeric() || c == '\u{200C}' || c == '\u{200D}')
}
/// White space as JavaScript counts it.
pub fn space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0B' | '\x0C' | '\r' | ' ' | '\u{A0}' | '\u{FEFF}' | '\u{2028}' | '\u{2029}') || !c.is_ascii() && c.is_whitespace() && c != '\u{85}'
}

impl<'a> Parser<'a> {
    pub fn new(src: &'a str) -> R<Parser<'a>> {
        Parser::of(src, false)
    }
    pub fn of(src: &'a str, hidden: bool) -> R<Parser<'a>> {
        let mut p = Parser { s: src.as_bytes(), src, i: 0, t: T::Eof, at: 0, end: 0, nl: false, names: vec![], find: HashMap::new(), funs: vec![], captured: vec![], solid: 0, depth: 0, low: 0, hidden, shell: false };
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
        matches!(&self.t, T::P(q) if *q == p)
    }
    fn is_word(&self, w: &str) -> bool {
        matches!(self.t, T::Id(n, true) if self.text(n) == w)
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
            T::Eof => "end of script".into(),
            T::Id(n, _) if RESERVED.contains(&self.text(*n)) => format!("keyword '{}'", self.text(*n)),
            T::Id(..) => "identifier".into(),
            T::Private(_) => "private identifier".into(),
            T::P(p) => format!("'{p}'"),
            T::Num(_) => "numeric literal".into(),
            T::Big(_) => "bigint literal".into(),
            T::Str(_) => "string literal".into(),
            T::Tpl(..) => "template string".into(),
            T::Regex(..) => "regular expression literal".into(),
        }
    }
    fn want(&mut self, p: &str, msg: &str) -> R<()> {
        if self.eat(p)? { Ok(()) } else { self.fail(if msg.is_empty() { format!("unexpected token: {}", self.show()) } else { msg.into() }) }
    }
    fn semi(&mut self) -> R<()> {
        if self.eat(";")? || self.is("}") || self.t == T::Eof || self.nl { Ok(()) } else { self.fail(format!("unexpected token: {}", self.show())) }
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
            T::Id(n, _) if !RESERVED.contains(&self.text(n)) => {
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
        while self.t != T::Eof {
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
        if self.t != T::Eof {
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
        while let T::Str(_) = &self.t {
            let raw = &self.src[self.at as usize + 1..self.i - 1];
            let strict = raw == "use strict";
            self.next()?;
            if !(self.is(";") || self.is("}") || self.t == T::Eof || self.nl) {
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
            if self.t == T::Eof {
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
            if self.t == T::Eof {
                return self.fail("missing } after function body");
            }
            v.push(self.stmt()?);
        }
        self.next()?;
        Ok(v)
    }
    fn block(&mut self) -> R<Vec<Stmt>> {
        self.want("{", "missing { before block")?;
        let mut v = vec![];
        while !self.is("}") {
            if self.t == T::Eof {
                return self.fail("missing } in compound statement");
            }
            v.push(self.stmt()?);
        }
        self.next()?;
        Ok(v)
    }
    fn stmt(&mut self) -> R<Stmt> {
        self.deeper()?;
        let pos = self.at;
        let s = self.stmt2()?;
        self.depth -= 1;
        Ok(Stmt { pos, s })
    }
    fn cond(&mut self) -> R<Node> {
        self.want("(", "missing ( before condition")?;
        let e = self.expr(true)?;
        if !self.is(")") {
            return self.fail("missing ) after condition");
        }
        self.next()?;
        Ok(e)
    }
    fn is_async_fn(&self) -> bool {
        self.is_word("async") && self.ahead(true).starts_with("function")
    }
    fn stmt2(&mut self) -> R<S> {
        if self.is("{") {
            return Ok(S::Block(self.block()?));
        }
        if self.eat(";")? {
            return Ok(S::Empty);
        }
        let T::Id(n, true) = self.t else { return self.expr_stmt() };
        let word = self.names[n as usize].clone();
        match &word[..] {
            "var" | "const" => {
                self.next()?;
                let v = self.decls(if &word[..] == "var" { Decl::Var } else { Decl::Const }, true)?;
                self.semi()?;
                return Ok(v);
            }
            "let" => {
                let after = self.ahead(false);
                if after.starts_with(|c| id_start(c) || c == '[' || c == '{') && !after.starts_with("in ") && !after.starts_with("instanceof ") {
                    self.next()?;
                    let v = self.decls(Decl::Let, true)?;
                    self.semi()?;
                    return Ok(v);
                }
            }
            "function" => {
                let from = self.at;
                self.next()?;
                return self.fn_decl(from, false);
            }
            "async" if self.is_async_fn() => {
                let from = self.at;
                self.next()?;
                self.next()?;
                return self.fn_decl(from, true);
            }
            "class" => return Ok(S::Class(self.class()?)),
            "if" => {
                self.next()?;
                let c = self.cond()?;
                let a = self.stmt()?;
                let b = if self.eat_word("else")? { Some(Box::new(self.stmt()?)) } else { None };
                return Ok(S::If(c, Box::new(a), b));
            }
            "for" => return self.for_stmt(),
            "while" => {
                self.next()?;
                let c = self.cond()?;
                return Ok(S::While(c, Box::new(self.stmt()?)));
            }
            "do" => {
                self.next()?;
                let b = self.stmt()?;
                if !self.eat_word("while")? {
                    return self.fail("missing while after do-loop body");
                }
                let c = self.cond()?;
                self.eat(";")?;
                return Ok(S::Do(Box::new(b), c));
            }
            "break" | "continue" => {
                self.next()?;
                let l = match self.t {
                    T::Id(l, _) if !self.nl && !RESERVED.contains(&self.text(l)) => {
                        self.next()?;
                        Some(l)
                    }
                    _ => None,
                };
                self.semi()?;
                return Ok(if &word[..] == "break" { S::Break(l) } else { S::Continue(l) });
            }
            "return" => {
                if self.funs.last().unwrap().program {
                    return self.fail("return not in function");
                }
                self.next()?;
                let v = if self.is(";") || self.is("}") || self.t == T::Eof || self.nl { None } else { Some(self.expr(true)?) };
                self.semi()?;
                return Ok(S::Return(v));
            }
            "throw" => {
                self.next()?;
                if self.nl {
                    return self.fail("no line break is allowed between 'throw' and its expression");
                }
                let v = self.expr(true)?;
                self.semi()?;
                return Ok(S::Throw(v));
            }
            "try" => {
                self.next()?;
                if !self.is("{") {
                    return self.fail("missing { before try block");
                }
                let b = self.block()?;
                let mut c = None;
                if self.eat_word("catch")? {
                    let mut p = None;
                    if self.eat("(")? {
                        p = Some(self.pattern()?);
                        self.want(")", "missing ) after catch")?;
                    }
                    c = Some((p, self.block()?));
                }
                let f = if self.eat_word("finally")? { Some(self.block()?) } else { None };
                if c.is_none() && f.is_none() {
                    return self.fail("missing catch or finally after try");
                }
                return Ok(S::Try(b, c, f));
            }
            "switch" => {
                self.next()?;
                let v = self.cond()?;
                self.want("{", "missing { before switch body")?;
                let (mut cases, mut has) = (vec![], false);
                while !self.eat("}")? {
                    let c = if self.eat_word("case")? {
                        Some(self.expr(true)?)
                    } else if self.eat_word("default")? {
                        if std::mem::replace(&mut has, true) {
                            return self.fail("more than one switch default");
                        }
                        None
                    } else {
                        return self.fail(format!("unexpected token: {}", self.show()));
                    };
                    self.want(":", "missing : after case label")?;
                    let mut b = vec![];
                    while !(self.is("}") || self.is_word("case") || self.is_word("default") || self.t == T::Eof) {
                        b.push(self.stmt()?);
                    }
                    cases.push((c, b));
                }
                return Ok(S::Switch(v, cases));
            }
            "debugger" => {
                self.next()?;
                self.semi()?;
                return Ok(S::Empty);
            }
            "with" => return self.fail(if self.strict() { "strict mode code may not contain 'with' statements" } else { "'with' statements are not supported" }),
            "import" | "export" => return self.fail(format!("{word} declarations may only appear at top level of a module")),
            _ => {}
        }
        if !RESERVED.contains(&&word[..]) && self.ahead(false).starts_with(':') {
            self.next()?;
            self.next()?;
            return Ok(S::Label(n, Box::new(self.stmt()?)));
        }
        self.expr_stmt()
    }
    fn expr_stmt(&mut self) -> R<S> {
        let e = self.expr(true)?;
        self.semi()?;
        Ok(S::Expr(e))
    }
    fn fn_decl(&mut self, from: u32, is_async: bool) -> R<S> {
        let gener = self.eat("*")?;
        if self.is("(") {
            return self.fail("function statement requires a name");
        }
        let n = self.binding()?;
        if !self.strict() {
            self.funs.last_mut().unwrap().vars.push(n);
        }
        self.used(n);
        let f = self.function(Fun { name: Some(n), decl: true, gener, is_async, ..Default::default() }, from)?;
        Ok(S::Func(f))
    }
    fn decls(&mut self, k: Decl, allow_in: bool) -> R<S> {
        let mut v = vec![];
        loop {
            let p = self.pattern()?;
            if k == Decl::Var {
                let mut names = vec![];
                bound(&p, &mut names);
                self.funs.last_mut().unwrap().vars.extend(names);
            }
            let init = if self.eat("=")? { Some(self.assign(allow_in)?) } else { None };
            let each = self.is_word("of") || self.is_word("in") && !allow_in;
            if init.is_none() && !each {
                if !matches!(p, Pat::To(_)) {
                    return self.fail("missing = in destructuring declaration");
                }
                if k == Decl::Const {
                    return self.fail("missing = in const declaration");
                }
            }
            v.push((p, init));
            if !self.eat(",")? {
                return Ok(S::Var(k, v));
            }
        }
    }
    fn for_stmt(&mut self) -> R<S> {
        self.next()?;
        if self.shell {
            self.eat_word("await")?;
        }
        self.want("(", "missing ( after for")?;
        let pos = self.at;
        let mut init = None;
        if !self.is(";") {
            let k = if self.is_word("var") {
                Some(Decl::Var)
            } else if self.is_word("const") {
                Some(Decl::Const)
            } else if self.is_word("let") && self.ahead(false).starts_with(|c| id_start(c) || c == '[' || c == '{') {
                Some(Decl::Let)
            } else {
                None
            };
            let s = if let Some(k) = k {
                self.next()?;
                self.decls(k, false)?
            } else {
                S::Expr(self.expr(false)?)
            };
            let of = self.is_word("of");
            if of || self.is_word("in") {
                self.next()?;
                let (k, p) = match s {
                    S::Var(k, mut v) if v.len() == 1 => (Some(k), v.pop().unwrap().0),
                    S::Expr(e) => (None, self.to_pat(e)?),
                    _ => return self.fail("invalid for-in/of left-hand side"),
                };
                let e = if of { self.assign(true)? } else { self.expr(true)? };
                if !self.is(")") {
                    return self.fail("missing ) after for-loop control");
                }
                self.next()?;
                return Ok(S::Each(k, p, e, Box::new(self.stmt()?), of));
            }
            init = Some(Box::new(Stmt { pos, s }));
        }
        self.want(";", "missing ; after for-loop initializer")?;
        let c = if self.is(";") { None } else { Some(self.expr(true)?) };
        self.want(";", "missing ; after for-loop condition")?;
        let u = if self.is(")") { None } else { Some(self.expr(true)?) };
        if !self.is(")") {
            return self.fail("missing ) after for-loop control");
        }
        self.next()?;
        Ok(S::For(init, c, u, Box::new(self.stmt()?)))
    }

    // ---- patterns ----

    fn pattern(&mut self) -> R<Pat> {
        self.deeper()?;
        let pos = self.at;
        let p = if self.eat("[")? {
            let (mut v, mut rest) = (vec![], None);
            while !self.is("]") {
                if self.eat(",")? {
                    v.push(None);
                    continue;
                }
                if self.eat("...")? {
                    rest = Some(Box::new(self.pattern()?));
                    if !self.is("]") {
                        return self.fail("rest element may not have a trailing comma");
                    }
                    break;
                }
                let p = self.pattern()?;
                let d = if self.eat("=")? { Some(self.assign(true)?) } else { None };
                v.push(Some((p, d)));
                if !self.is("]") {
                    self.want(",", "missing ] after element list")?;
                }
            }
            self.next()?;
            Pat::Arr(v, rest, pos)
        } else if self.eat("{")? {
            let (mut v, mut rest) = (vec![], None);
            while !self.is("}") {
                if self.eat("...")? {
                    rest = Some(Box::new(self.pattern()?));
                    if !self.is("}") {
                        return self.fail("rest element may not have a trailing comma");
                    }
                    break;
                }
                let at = self.at;
                let short = matches!(self.t, T::Id(n, _) if !RESERVED.contains(&self.text(n)));
                let k = self.prop_key()?;
                let p = if self.eat(":")? {
                    self.pattern()?
                } else {
                    let (PKey::Name(n), true) = (&k, short) else { return self.fail("missing : after property id") };
                    Pat::To(Node { pos: at, e: E::Name(*n) })
                };
                let d = if self.eat("=")? { Some(self.assign(true)?) } else { None };
                v.push((k, p, d));
                if !self.is("}") {
                    self.want(",", "missing } after property list")?;
                }
            }
            self.next()?;
            Pat::Obj(v, rest, pos)
        } else {
            let n = self.binding()?;
            if self.strict() && matches!(self.text(n), "eval" | "arguments") {
                return self.fail(format!("'{}' can't be defined or assigned to in strict mode code", self.text(n)));
            }
            self.used(n);
            Pat::To(Node { pos, e: E::Name(n) })
        };
        self.depth -= 1;
        Ok(p)
    }
    /// Reads an expression that turned out to be the target of an assignment as a pattern.
    fn to_pat(&mut self, n: Node) -> R<Pat> {
        let pos = n.pos;
        let bad = |s: &Self| Err(Bad { msg: "invalid destructuring target".into(), pos: s.at });
        let split = |s: &mut Self, x: Node| -> R<(Pat, Option<Node>)> {
            match x.e {
                E::Set(Set::Plain, a, b) => Ok((s.to_pat(*a)?, Some(*b))),
                E::SetPat(p, b) => Ok((*p, Some(*b))),
                _ => Ok((s.to_pat(x)?, None)),
            }
        };
        Ok(match n.e {
            E::Name(_) | E::Dot(..) | E::Index(..) => Pat::To(n),
            E::Paren(x) if matches!(x.e, E::Name(_) | E::Dot(..) | E::Index(..)) => Pat::To(*x),
            E::Arr(v) => {
                let (mut out, mut rest) = (vec![], None);
                let many = v.len();
                for (i, x) in v.into_iter().enumerate() {
                    match x {
                        None => out.push(None),
                        Some(Node { e: E::Spread(x), .. }) if i + 1 == many => rest = Some(Box::new(self.to_pat(*x)?)),
                        Some(x) => out.push(Some(split(self, x)?)),
                    }
                }
                Pat::Arr(out, rest, pos)
            }
            E::Obj(v) => {
                let (mut out, mut rest) = (vec![], None);
                for d in v {
                    let Some(x) = d.val else { return bad(self) };
                    match d.kind {
                        PKind::Value | PKind::Cover => {
                            let (p, i) = split(self, x)?;
                            out.push((d.key, p, i));
                        }
                        PKind::Spread => rest = Some(Box::new(self.to_pat(x)?)),
                        _ => return bad(self),
                    }
                }
                Pat::Obj(out, rest, pos)
            }
            _ => return bad(self),
        })
    }

    // ---- expressions ----

    pub fn expr(&mut self, allow_in: bool) -> R<Node> {
        let pos = self.at;
        let e = self.assign(allow_in)?;
        if !self.is(",") {
            return Ok(e);
        }
        let mut v = vec![e];
        while self.eat(",")? {
            if self.is(")") && self.ahead(false).starts_with("=>") {
                break; // (a, b,) => ...
            }
            v.push(if self.is("...") { self.spread()? } else { self.assign(allow_in)? });
        }
        Ok(Node { pos, e: E::Seq(v) })
    }
    fn spread(&mut self) -> R<Node> {
        let pos = self.at;
        self.next()?;
        Ok(Node { pos, e: E::Spread(Box::new(self.assign(true)?)) })
    }
    /// An arrow function whose parameters have been read as `head`, starting at the given places in the text and in the
    /// lists of names used and of names that functions use.
    fn arrow(&mut self, head: Option<Node>, from: u32, mark: (usize, usize), is_async: bool) -> R<Node> {
        let mut f = Fun { arrow: true, is_async, ..Default::default() };
        // names in the parameters belong to the new function
        let refs = self.funs.last().unwrap().refs[mark.0..].to_vec();
        // the head was read as part of the function around: what a function in it uses is used inside this one
        let inner = self.captured[mark.1..].iter().copied().collect();
        let list = match head {
            None => vec![],
            Some(Node { e: E::Seq(v), .. }) => v,
            Some(x) => vec![x],
        };
        let many = list.len();
        for (i, x) in list.into_iter().enumerate() {
            match x.e {
                E::Spread(x) if i + 1 == many => f.rest = Some(self.to_pat(*x)?),
                E::Set(Set::Plain, a, b) => f.params.push((self.to_pat(*a)?, Some(*b))),
                E::SetPat(p, b) => f.params.push((*p, Some(*b))),
                E::Paren(_) | E::Dot(..) | E::Index(..) => return self.fail("invalid arrow-function parameters"),
                _ => {
                    let p = self.to_pat(x).map_err(|e| Bad { msg: "invalid arrow-function parameters".into(), ..e })?;
                    f.params.push((p, None));
                }
            }
        }
        let strict = self.strict();
        self.funs.push(Ctx { seen: self.captured.len(), strict, refs, inner, is_async, ..Default::default() });
        self.deeper()?;
        if self.nl {
            return self.fail("no line break is allowed between arrow function parameters and '=>'");
        }
        self.next()?;
        if self.is("{") {
            f.body = self.body()?;
        } else {
            let e = self.assign(true)?;
            f.body = vec![Stmt { pos: e.pos, s: S::Return(Some(e)) }];
        }
        f.src = (from, self.end);
        self.depth -= 1;
        Ok(Node { pos: from, e: E::Func(Rc::new(self.close(f))) })
    }
    fn assign(&mut self, allow_in: bool) -> R<Node> {
        self.deeper()?;
        let e = self.assign2(allow_in)?;
        self.depth -= 1;
        Ok(e)
    }
    fn assign2(&mut self, allow_in: bool) -> R<Node> {
        let pos = self.at;
        let mark = (self.funs.last().unwrap().refs.len(), self.captured.len());
        if self.is_word("yield") && self.funs.last().unwrap().gener {
            self.next()?;
            let all = !self.nl && self.eat("*")?;
            let none = self.nl && !all || matches!(self.t, T::P(")" | "]" | "}" | "," | ";" | ":")) || self.t == T::Eof || self.is_word("in");
            let v = if none { None } else { Some(Box::new(self.assign(allow_in)?)) };
            return Ok(Node { pos, e: E::Yield(v, all) });
        }
        // async x => ... and async (x) => ...
        if self.is_word("async") && !self.is_async_fn() {
            // no line break between async and what follows
            let after = self.ahead(true);
            if after.starts_with(id_start) && past(after.trim_start_matches(id_part)).starts_with("=>") || after.starts_with('(') && arrow_after(after, |n| self.hidden || crate::base::work::more(n)) {
                self.next()?;
                let mark = (self.funs.last().unwrap().refs.len(), self.captured.len());
                if self.eat("(")? {
                    let h = if self.is(")") { None } else { Some(if self.is("...") { self.spread()? } else { self.expr(true)? }) };
                    self.want(")", "missing ) in parenthetical")?;
                    return self.arrow(h, pos, mark, true);
                }
                let at = self.at;
                let n = self.binding()?;
                self.used(n);
                return self.arrow(Some(Node { pos: at, e: E::Name(n) }), pos, mark, true);
            }
        }
        let after = self.ahead(false);
        if self.is("(") && (after.starts_with(')') || after.starts_with("...")) {
            // () => and (...rest) =>
            self.next()?;
            let h = if self.is("...") { Some(self.spread()?) } else { None };
            if !self.is(")") || !self.ahead(false).starts_with("=>") {
                return self.fail(format!("expected expression, got {}", self.show()));
            }
            self.next()?;
            return self.arrow(h, pos, mark, false);
        }
        let e = self.cond_expr(allow_in)?;
        if self.is("=>") {
            let ok = matches!(e.e, E::Name(_) | E::Paren(_));
            if !ok {
                return self.fail("invalid arrow-function parameters");
            }
            let e = if let E::Paren(x) = e.e { *x } else { e };
            return self.arrow(Some(e), pos, mark, false);
        }
        let T::P(p) = self.t else { return Ok(e) };
        let k = match p {
            "=" => Set::Plain,
            "+=" => Set::Bin(Bin::Add),
            "-=" => Set::Bin(Bin::Sub),
            "*=" => Set::Bin(Bin::Mul),
            "/=" => Set::Bin(Bin::Div),
            "%=" => Set::Bin(Bin::Mod),
            "**=" => Set::Bin(Bin::Exp),
            "<<=" => Set::Bin(Bin::Shl),
            ">>=" => Set::Bin(Bin::Shr),
            ">>>=" => Set::Bin(Bin::Ushr),
            "&=" => Set::Bin(Bin::And),
            "|=" => Set::Bin(Bin::Or),
            "^=" => Set::Bin(Bin::Xor),
            "&&=" => Set::Logic(Logic::And),
            "||=" => Set::Logic(Logic::Or),
            "??=" => Set::Logic(Logic::Nullish),
            _ => return Ok(e),
        };
        if k == Set::Plain && matches!(e.e, E::Arr(_) | E::Obj(_)) {
            let p = self.to_pat(e)?;
            self.next()?;
            let v = self.assign(allow_in)?;
            return Ok(Node { pos, e: E::SetPat(Box::new(p), Box::new(v)) });
        }
        let e = self.target(e, "invalid assignment left-hand side")?;
        self.next()?;
        let v = self.assign(allow_in)?;
        Ok(Node { pos, e: E::Set(k, Box::new(e), Box::new(v)) })
    }
    /// Checks that something can be assigned to.
    fn target(&self, mut e: Node, msg: &str) -> R<Node> {
        while let E::Paren(x) = e.e {
            e = *x;
        }
        match &e.e {
            E::Name(n) if self.strict() && matches!(self.text(*n), "eval" | "arguments") => self.fail(format!("'{}' can't be defined or assigned to in strict mode code", self.text(*n))),
            E::Name(_) | E::Dot(..) | E::Index(..) => Ok(e),
            _ => self.fail(msg),
        }
    }
    fn cond_expr(&mut self, allow_in: bool) -> R<Node> {
        let pos = self.at;
        let c = self.binary(0, allow_in)?;
        if !self.eat("?")? {
            return Ok(c);
        }
        let a = self.assign(true)?;
        self.want(":", "missing : in conditional expression")?;
        let b = self.assign(allow_in)?;
        Ok(Node { pos, e: E::Cond(Box::new([c, a, b])) })
    }
    fn operator(&self, allow_in: bool) -> Option<(u8, Set)> {
        let b = |l, x| Some((l, Set::Bin(x)));
        match &self.t {
            T::P(p) => match *p {
                "??" => Some((1, Set::Logic(Logic::Nullish))),
                "||" => Some((2, Set::Logic(Logic::Or))),
                "&&" => Some((3, Set::Logic(Logic::And))),
                "|" => b(4, Bin::Or),
                "^" => b(5, Bin::Xor),
                "&" => b(6, Bin::And),
                "==" => b(7, Bin::Eq),
                "!=" => b(7, Bin::Ne),
                "===" => b(7, Bin::Seq),
                "!==" => b(7, Bin::Sne),
                "<" => b(8, Bin::Lt),
                "<=" => b(8, Bin::Le),
                ">" => b(8, Bin::Gt),
                ">=" => b(8, Bin::Ge),
                "<<" => b(9, Bin::Shl),
                ">>" => b(9, Bin::Shr),
                ">>>" => b(9, Bin::Ushr),
                "+" => b(10, Bin::Add),
                "-" => b(10, Bin::Sub),
                "*" => b(11, Bin::Mul),
                "/" => b(11, Bin::Div),
                "%" => b(11, Bin::Mod),
                "**" => b(12, Bin::Exp),
                _ => None,
            },
            T::Id(n, true) => match self.text(*n) {
                "in" if allow_in => b(8, Bin::In),
                "instanceof" => b(8, Bin::Inst),
                _ => None,
            },
            _ => None,
        }
    }
    fn binary(&mut self, min: u8, allow_in: bool) -> R<Node> {
        let pos = self.at;
        let low = std::mem::replace(&mut self.low, self.depth);
        let mut a = self.unary()?;
        while let Some((l, k)) = self.operator(allow_in) {
            if l <= min && !(l == 12 && min == 12) {
                break;
            }
            self.wrap()?; // the tree gets one level deeper with each of a row of operators
            if l == 12 && matches!(a.e, E::Un(..)) {
                return self.fail("unparenthesized unary expression can't appear on the left-hand side of '**'");
            }
            self.next()?;
            self.deeper()?;
            let b = self.binary(if l == 12 { 11 } else { l }, allow_in)?;
            self.depth -= 1;
            let mixed = |n: &Node| matches!(n.e, E::Logic(Logic::And | Logic::Or, ..));
            if k == Set::Logic(Logic::Nullish) && (mixed(&a) || mixed(&b)) || matches!(k, Set::Logic(Logic::And | Logic::Or)) && matches!(a.e, E::Logic(Logic::Nullish, ..)) {
                return self.fail("cannot use `??` unparenthesized within `||` and `&&` expressions");
            }
            let (a2, b) = (Box::new(a), Box::new(b));
            a = Node {
                pos,
                e: match k {
                    Set::Bin(k) => E::Bin(k, a2, b),
                    Set::Logic(k) => E::Logic(k, a2, b),
                    Set::Plain => unreachable!(),
                },
            };
        }
        self.low = self.low.max(low);
        Ok(a)
    }
    fn unary(&mut self) -> R<Node> {
        let pos = self.at;
        let k = match &self.t {
            T::P("-") => Some(Un::Neg),
            T::P("+") => Some(Un::Plus),
            T::P("!") => Some(Un::Not),
            T::P("~") => Some(Un::BitNot),
            T::Id(n, true) => match self.text(*n) {
                "typeof" => Some(Un::Typeof),
                "void" => Some(Un::Void),
                "delete" => Some(Un::Delete),
                _ => None,
            },
            _ => None,
        };
        if let Some(k) = k {
            self.deeper()?;
            self.next()?;
            let x = self.unary()?;
            self.depth -= 1;
            if k == Un::Delete && self.strict() && matches!(x.e, E::Name(_)) {
                return self.fail("applying the 'delete' operator to an unqualified name is deprecated");
            }
            return Ok(Node { pos, e: E::Un(k, Box::new(x)) });
        }
        if self.is("++") || self.is("--") {
            let inc = self.is("++");
            self.deeper()?;
            self.next()?;
            let x = self.unary()?;
            self.depth -= 1;
            let x = self.target(x, "invalid increment/decrement operand")?;
            return Ok(Node { pos, e: E::Step(inc, true, Box::new(x)) });
        }
        if self.is_word("await") && self.funs.last().unwrap().is_async {
            self.deeper()?;
            self.next()?;
            let x = self.unary()?;
            self.depth -= 1;
            return Ok(Node { pos, e: E::Await(Box::new(x)) });
        }
        if self.shell && self.is_word("await") && self.ahead(true).starts_with(|c| id_start(c) || matches!(c, '(' | '[' | '{' | '\'' | '"' | '`') || c.is_ascii_digit()) {
            let f = self.name("__await");
            self.used(f);
            self.deeper()?;
            self.next()?;
            let x = self.unary()?;
            self.depth -= 1;
            return Ok(Node { pos, e: E::Call(Box::new(Node { pos, e: E::Name(f) }), vec![x], false, pos) });
        }
        let x = self.postfix()?;
        if (self.is("++") || self.is("--")) && !self.nl {
            let inc = self.is("++");
            let x = self.target(x, "invalid increment/decrement operand")?;
            self.next()?;
            return Ok(Node { pos, e: E::Step(inc, false, Box::new(x)) });
        }
        Ok(x)
    }
    fn args(&mut self) -> R<Vec<Node>> {
        self.next()?;
        let mut v = vec![];
        while !self.is(")") {
            v.push(if self.is("...") { self.spread()? } else { self.assign(true)? });
            if !self.is(")") {
                self.want(",", "missing ) after argument list")?;
            }
        }
        self.next()?;
        Ok(v)
    }
    fn postfix(&mut self) -> R<Node> {
        let pos = self.at;
        let low = std::mem::replace(&mut self.low, self.depth);
        let mut e = if self.is_word("new") { self.new_expr()? } else { self.primary()? };
        let mut chain = false;
        loop {
            self.wrap()?;
            let mut opt = false;
            if self.is("?.") {
                self.next()?;
                (opt, chain) = (true, true);
            }
            if self.is("(") {
                let at = self.at;
                let a = self.args()?;
                e = Node { pos, e: E::Call(Box::new(e), a, opt, at) };
            } else if self.is("[") {
                e = self.index(e, pos, opt)?;
            } else if opt || self.is(".") {
                if !opt {
                    self.next()?;
                }
                let at = self.at;
                let n = self.member()?;
                e = Node { pos, e: E::Dot(Box::new(e), n, opt, at) };
            } else if let T::Tpl(..) = &self.t {
                if chain {
                    return self.fail("tagged template cannot be used with optional chain");
                }
                let (t, v) = self.tpl_rest()?;
                e = Node { pos, e: E::Tagged(Box::new(e), t, v) };
            } else {
                break;
            }
        }
        self.low = self.low.max(low);
        Ok(if chain { Node { pos, e: E::Chain(Box::new(e)) } } else { e })
    }
    fn member(&mut self) -> R<Name> {
        match self.t {
            T::Id(n, _) | T::Private(n) => {
                self.next()?;
                Ok(n)
            }
            _ => self.fail("missing name after . operator"),
        }
    }
    fn index(&mut self, e: Node, pos: u32, opt: bool) -> R<Node> {
        self.next()?;
        let k = self.expr(true)?;
        if !self.is("]") {
            return self.fail("missing ] in index expression");
        }
        self.next()?;
        Ok(Node { pos, e: E::Index(Box::new(e), Box::new(k), opt) })
    }
    fn new_expr(&mut self) -> R<Node> {
        self.deeper()?;
        let pos = self.at;
        self.next()?;
        if self.eat(".")? {
            if !self.is_word("target") {
                return self.fail("unexpected token: identifier");
            }
            self.next()?;
            self.depth -= 1;
            return Ok(Node { pos, e: E::NewTarget });
        }
        let at = self.at;
        let low = std::mem::replace(&mut self.low, self.depth);
        let mut e = if self.is_word("new") { self.new_expr()? } else { self.primary()? };
        loop {
            self.wrap()?;
            if self.is("[") {
                e = self.index(e, at, false)?;
            } else if self.is(".") {
                self.next()?;
                let p = self.at;
                let n = self.member()?;
                e = Node { pos: at, e: E::Dot(Box::new(e), n, false, p) };
            } else {
                break;
            }
        }
        self.low = self.low.max(low);
        self.depth -= 1;
        let a = if self.is("(") { self.args()? } else { vec![] };
        Ok(Node { pos, e: E::New(Box::new(e), a) })
    }
    #[allow(clippy::type_complexity)]
    fn tpl_rest(&mut self) -> R<(Vec<(Option<Text>, Text)>, Vec<Node>)> {
        let (mut t, mut v) = (vec![], vec![]);
        loop {
            let T::Tpl(c, r, end) = self.t.clone() else { unreachable!() };
            t.push((c, r));
            if end {
                self.next()?;
                return Ok((t, v));
            }
            self.next()?;
            v.push(self.expr(true)?);
            if !self.is("}") {
                return self.fail("missing } in template string");
            }
            // the text goes on right after the brace
            self.at = self.i as u32;
            self.t = self.template()?;
        }
    }
    fn primary(&mut self) -> R<Node> {
        let pos = self.at;
        let e = match self.t.clone() {
            T::Num(d) => {
                self.next()?;
                E::Num(d)
            }
            T::Big(d) => {
                self.next()?;
                E::Big(d)
            }
            T::Str(s) => {
                self.next()?;
                E::Str(s)
            }
            T::Regex(b, f) => {
                self.next()?;
                E::Regex(b, f)
            }
            T::Tpl(..) => {
                let (t, v) = self.tpl_rest()?;
                E::Tpl(t, v)
            }
            T::P("(") => {
                self.next()?;
                let x = if self.is("...") { self.spread()? } else { self.expr(true)? };
                if !self.is(")") {
                    return self.fail("missing ) in parenthetical");
                }
                self.next()?;
                E::Paren(Box::new(x))
            }
            T::P("[") => {
                self.next()?;
                let mut v = vec![];
                while !self.is("]") {
                    if self.eat(",")? {
                        v.push(None);
                        continue;
                    }
                    v.push(Some(if self.is("...") { self.spread()? } else { self.assign(true)? }));
                    if !self.is("]") {
                        self.want(",", "missing ] after element list")?;
                    }
                }
                self.next()?;
                E::Arr(v)
            }
            T::P("{") => E::Obj(self.object()?),
            T::P("/" | "/=") => {
                self.i = pos as usize;
                self.t = self.regex()?;
                return self.primary();
            }
            T::Private(n) => {
                self.next()?;
                if !self.is_word("in") {
                    return self.fail("illegal character U+0023");
                }
                E::Str(Text::new(self.text(n)))
            }
            T::Id(n, plain) => {
                let word = self.names[n as usize].clone();
                match &word[..] {
                    "function" => return self.fn_expr(pos, false),
                    "async" if plain && self.is_async_fn() => {
                        self.next()?;
                        return self.fn_expr(pos, true);
                    }
                    "class" => {
                        let c = self.class()?;
                        return Ok(Node { pos, e: E::Class(Box::new(c)) });
                    }
                    "this" => {
                        self.next()?;
                        E::This
                    }
                    "super" => {
                        self.next()?;
                        if !(self.is("(") || self.is(".") || self.is("[")) {
                            return self.fail("unexpected token: keyword 'super'");
                        }
                        E::Super
                    }
                    "null" => {
                        self.next()?;
                        E::Null
                    }
                    "true" | "false" => {
                        self.next()?;
                        E::Bool(&word[..] == "true")
                    }
                    w if RESERVED.contains(&w) => return self.fail(format!("expected expression, got {}", self.show())),
                    _ => {
                        self.next()?;
                        self.used(n);
                        E::Name(n)
                    }
                }
            }
            _ => return self.fail(format!("expected expression, got {}", self.show())),
        };
        Ok(Node { pos, e })
    }
    fn fn_expr(&mut self, pos: u32, is_async: bool) -> R<Node> {
        self.next()?;
        let gener = self.eat("*")?;
        let name = if self.is("(") || !matches!(self.t, T::Id(..)) { None } else { Some(self.binding()?) };
        let f = self.function(Fun { name, gener, is_async, ..Default::default() }, pos)?;
        Ok(Node { pos, e: E::Func(f) })
    }
    /// The name of a property as it is written in objects, classes and patterns.
    fn prop_key(&mut self) -> R<PKey> {
        Ok(match self.t.clone() {
            T::Id(n, _) => {
                self.next()?;
                PKey::Name(n)
            }
            T::Private(n) => {
                self.next()?;
                PKey::Private(n)
            }
            T::Str(s) => {
                let s = s.string();
                self.next()?;
                PKey::Name(self.name(&s))
            }
            T::Num(d) => {
                self.next()?;
                PKey::Name(self.name(&crate::scripts::js_num::show(d)))
            }
            T::Big(d) => {
                self.next()?;
                PKey::Name(self.name(&d))
            }
            T::P("[") => {
                self.next()?;
                let e = self.assign(true)?;
                if !self.is("]") {
                    return self.fail("missing ] in computed property name");
                }
                self.next()?;
                PKey::Expr(Box::new(e))
            }
            _ => return self.fail(format!("expected property name, got {}", self.show())),
        })
    }
    /// Words before a name: get, set, async, static and *. Gives (kind, async, generator).
    fn prefix(&mut self) -> R<(PKind, bool, bool)> {
        let (mut k, mut a) = (PKind::Value, false);
        if let T::Id(n, true) = self.t {
            let after = self.ahead(false);
            let name = !after.starts_with(['(', ',', ':', '=', ';', '}']);
            match self.text(n) {
                "get" if name => k = PKind::Get,
                "set" if name => k = PKind::Set,
                "async" if name => a = true,
                _ => {}
            }
            if k != PKind::Value || a {
                self.next()?;
            }
        }
        let g = self.eat("*")?;
        Ok((k, a, g))
    }
    fn object(&mut self) -> R<Vec<PropDef>> {
        self.next()?;
        let mut v = vec![];
        while !self.is("}") {
            let pos = self.at;
            if self.eat("...")? {
                let x = self.assign(true)?;
                v.push(PropDef { pos, key: PKey::Name(0), kind: PKind::Spread, is_static: false, val: Some(x) });
            } else {
                let (kind, is_async, gener) = self.prefix()?;
                let short = matches!(self.t, T::Id(n, _) if !RESERVED.contains(&self.text(n)));
                let key = self.prop_key()?;
                let d = if kind != PKind::Value || is_async || gener || self.is("(") {
                    let name = if let PKey::Name(n) = key { Some(n) } else { None };
                    let f = self.function(Fun { name, method: true, is_async, gener, ..Default::default() }, pos)?;
                    PropDef { pos, key, kind: if kind == PKind::Value { PKind::Method } else { kind }, is_static: false, val: Some(Node { pos, e: E::Func(f) }) }
                } else if self.eat(":")? {
                    PropDef { pos, key, kind, is_static: false, val: Some(self.assign(true)?) }
                } else {
                    let (PKey::Name(n), true) = (&key, short) else { return self.fail("missing : after property id") };
                    let n = *n;
                    self.used(n);
                    let x = Node { pos, e: E::Name(n) };
                    if self.eat("=")? {
                        let i = self.assign(true)?;
                        PropDef { pos, key, kind: PKind::Cover, is_static: false, val: Some(Node { pos, e: E::Set(Set::Plain, Box::new(x), Box::new(i)) }) }
                    } else {
                        PropDef { pos, key, kind, is_static: false, val: Some(x) }
                    }
                };
                v.push(d);
            }
            if !self.is("}") {
                self.want(",", "missing } after property list")?;
            }
        }
        self.next()?;
        Ok(v)
    }
    fn class(&mut self) -> R<Class> {
        self.deeper()?;
        let from = self.at;
        self.next()?;
        let mut c = Class { name: None, base: None, ctor: None, items: vec![], src: (0, 0) };
        if !self.is("{") && !self.is_word("extends") {
            c.name = Some(self.binding()?);
        }
        if self.eat_word("extends")? {
            c.base = Some(self.postfix()?);
        }
        if !self.is("{") {
            return self.fail("missing { before class body");
        }
        self.next()?;
        let was = std::mem::replace(&mut self.funs.last_mut().unwrap().strict, true);
        while !self.is("}") {
            if self.eat(";")? {
                continue;
            }
            if self.t == T::Eof {
                return self.fail("missing } after class body");
            }
            let pos = self.at;
            let mut is_static = false;
            if self.is_word("static") && !self.ahead(false).starts_with(['(', '=', ';', '}']) {
                self.next()?;
                is_static = true;
                if self.is("{") {
                    let f = self.thunk(|p| p.body())?;
                    c.items.push(PropDef { pos, key: PKey::Name(0), kind: PKind::Static, is_static, val: Some(f) });
                    continue;
                }
            }
            let (kind, is_async, gener) = self.prefix()?;
            let key = self.prop_key()?;
            if kind != PKind::Value || is_async || gener || self.is("(") {
                let name = if let PKey::Name(n) | PKey::Private(n) = key { Some(n) } else { None };
                let ctor = matches!(key, PKey::Name(CONSTRUCTOR)) && !is_static && kind == PKind::Value;
                let f = Fun { name: if ctor { c.name } else { name }, method: true, is_async, gener, ctor: if ctor { 1 + c.base.is_some() as u8 } else { 0 }, ..Default::default() };
                let f = self.function(f, pos)?;
                if ctor {
                    if c.ctor.replace(f).is_some() {
                        return self.fail("a class may only have one constructor");
                    }
                    continue;
                }
                c.items.push(PropDef { pos, key, kind: if kind == PKind::Value { PKind::Method } else { kind }, is_static, val: Some(Node { pos, e: E::Func(f) }) });
            } else {
                // a field: its value is computed by a function of its own, with the new object as `this`
                let val = if self.is("=") {
                    self.next()?;
                    Some(self.thunk(|p| {
                        let e = p.assign(true)?;
                        Ok(vec![Stmt { pos: e.pos, s: S::Return(Some(e)) }])
                    })?)
                } else {
                    None
                };
                self.semi()?;
                c.items.push(PropDef { pos, key, kind: PKind::Field, is_static, val });
            }
        }
        self.next()?;
        self.funs.last_mut().unwrap().strict = was;
        c.src = (from, self.end);
        self.depth -= 1;
        Ok(c)
    }
    fn thunk(&mut self, f: impl FnOnce(&mut Self) -> R<Vec<Stmt>>) -> R<Node> {
        let pos = self.at;
        self.funs.push(Ctx { seen: self.captured.len(), strict: true, ..Default::default() });
        let body = f(self)?;
        let f = Fun { body, method: true, src: (pos, self.end), ..Default::default() };
        Ok(Node { pos, e: E::Func(Rc::new(self.close(f))) })
    }
}
/// The text past blanks and comments.
fn past(mut s: &str) -> &str {
    loop {
        s = s.trim_start_matches(space);
        match comment(s) {
            0 => return s,
            n => s = &s[n..],
        }
    }
}
/// Does an arrow follow the parentheses this starts with? Parentheses in comments, strings and patterns don't count.
/// `more` is asked for leave to go on, so that a long script stays within its time.
fn arrow_after(s: &str, mut more: impl FnMut(usize) -> bool) -> bool {
    let b = s.as_bytes();
    let (mut depth, mut i, mut before, mut asked) = (0, 0, b' ', 0);
    // Where each of " ' ` / and /* was last looked for in vain: up to there it is not looked for again, or many that
    // open and never close would each be read to the end.
    let mut open = [0; 5];
    while i < b.len() {
        if i >= asked {
            if !more(512) {
                return false;
            }
            asked = i + 4096;
        }
        let block = b[i..].starts_with(b"/*");
        let n = if block && i < open[4] { 0 } else { comment(s.get(i..).unwrap_or("")) };
        if n > 0 {
            i += n;
            continue;
        }
        if block {
            open[4] = b.len();
        }
        match b[i] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return past(&s[i + 1..]).starts_with("=>");
                }
            }
            // a slash where a value is wanted starts a pattern
            q @ (b'"' | b'\'' | b'`' | b'/') if q != b'/' || matches!(before, b'(' | b',' | b'=' | b':' | b'[' | b'?' | b'&' | b'|' | b'!') => {
                let k = match q {
                    b'"' => 0,
                    b'\'' => 1,
                    b'`' => 2,
                    _ => 3,
                };
                if i >= open[k] {
                    match closing(b, i, q) {
                        Ok(end) => i = end,
                        Err(end) => open[k] = end,
                    }
                }
            }
            _ => {}
        }
        if let Some(c) = b.get(i).filter(|c| !c.is_ascii_whitespace()) {
            before = *c;
        }
        i += 1;
    }
    false
}
/// Where the string or pattern that opens at `i` closes, or else how far it was read in vain.
fn closing(b: &[u8], i: usize, q: u8) -> Result<usize, usize> {
    let (mut j, mut class) = (i + 1, false);
    while j < b.len() {
        match b[j] {
            b'\\' => j += 1,
            b'[' if q == b'/' => class = true,
            b']' => class = false,
            b'\n' | b'\r' if q != b'`' => return Err(j),
            c if c == q && !class => return Ok(j),
            _ => {}
        }
        j += 1;
    }
    Err(b.len())
}
/// Names a pattern declares.
pub fn bound(p: &Pat, out: &mut Vec<Name>) {
    match p {
        Pat::To(Node { e: E::Name(n), .. }) => out.push(*n),
        Pat::To(_) => {}
        Pat::Arr(v, r, _) => {
            v.iter().flatten().for_each(|x| bound(&x.0, out));
            r.iter().for_each(|x| bound(x, out));
        }
        Pat::Obj(v, r, _) => {
            v.iter().for_each(|x| bound(&x.1, out));
            r.iter().for_each(|x| bound(x, out));
        }
    }
}
/// Digits in a base as a number.
pub fn radix(s: &str, base: u32) -> f64 {
    if let Ok(n) = u64::from_str_radix(s, base) {
        return n as f64;
    }
    s.chars().fold(0.0, |n, c| n * base as f64 + c.to_digit(base).unwrap_or(0) as f64)
}
