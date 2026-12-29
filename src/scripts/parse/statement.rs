//! Reads statements.
use crate::scripts::parse::lex::{Token, id_start};
use crate::scripts::parse::pattern::bound;
use crate::scripts::parse::tree::{Decl, Fun, Node, Pat, Stmt, StmtKind};
use crate::scripts::parse::{Parser, R, RESERVED};

impl<'a> Parser<'a> {
    fn block(&mut self) -> R<Vec<Stmt>> {
        self.want("{", "missing { before block")?;
        let mut v = vec![];
        while !self.is("}") {
            if self.t == Token::Eof {
                return self.fail("missing } in compound statement");
            }
            v.push(self.stmt()?);
        }
        self.next()?;
        Ok(v)
    }
    pub(super) fn stmt(&mut self) -> R<Stmt> {
        self.deeper()?;
        let pos = self.at;
        let s = self.stmt_kind()?;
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
    pub(super) fn is_async_fn(&self) -> bool {
        self.is_word("async") && self.ahead(true).starts_with("function")
    }
    fn stmt_kind(&mut self) -> R<StmtKind> {
        if self.is("{") {
            return Ok(StmtKind::Block(self.block()?));
        }
        if self.eat(";")? {
            return Ok(StmtKind::Empty);
        }
        let Token::Id(n, true) = self.t else { return self.expr_stmt() };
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
            "class" => return Ok(StmtKind::Class(self.class()?)),
            "if" => {
                self.next()?;
                let c = self.cond()?;
                let a = self.stmt()?;
                let b = if self.eat_word("else")? { Some(Box::new(self.stmt()?)) } else { None };
                return Ok(StmtKind::If(c, Box::new(a), b));
            }
            "for" => return self.for_stmt(),
            "while" => {
                self.next()?;
                let c = self.cond()?;
                return Ok(StmtKind::While(c, Box::new(self.stmt()?)));
            }
            "do" => return self.do_stmt(),
            "break" | "continue" => return self.jump_stmt(&word[..] == "break"),
            "return" => return self.return_stmt(),
            "throw" => return self.throw_stmt(),
            "try" => return self.try_stmt(),
            "switch" => return self.switch_stmt(),
            "debugger" => {
                self.next()?;
                self.semi()?;
                return Ok(StmtKind::Empty);
            }
            "with" => return self.fail(if self.strict() { "strict mode code may not contain 'with' statements" } else { "'with' statements are not supported" }),
            "import" | "export" => return self.fail(format!("{word} declarations may only appear at top level of a module")),
            _ => {}
        }
        if !RESERVED.contains(&&word[..]) && self.ahead(false).starts_with(':') {
            self.next()?;
            self.next()?;
            return Ok(StmtKind::Label(n, Box::new(self.stmt()?)));
        }
        self.expr_stmt()
    }
    fn do_stmt(&mut self) -> R<StmtKind> {
        self.next()?;
        let b = self.stmt()?;
        if !self.eat_word("while")? {
            return self.fail("missing while after do-loop body");
        }
        let c = self.cond()?;
        self.eat(";")?;
        Ok(StmtKind::Do(Box::new(b), c))
    }
    /// `break` or `continue`.
    fn jump_stmt(&mut self, leaves: bool) -> R<StmtKind> {
        self.next()?;
        let l = match self.t {
            Token::Id(l, _) if !self.nl && !RESERVED.contains(&self.text(l)) => {
                self.next()?;
                Some(l)
            }
            _ => None,
        };
        self.semi()?;
        Ok(if leaves { StmtKind::Break(l) } else { StmtKind::Continue(l) })
    }
    fn return_stmt(&mut self) -> R<StmtKind> {
        if self.funs.last().unwrap().program {
            return self.fail("return not in function");
        }
        self.next()?;
        let v = if self.is(";") || self.is("}") || self.t == Token::Eof || self.nl { None } else { Some(self.expr(true)?) };
        self.semi()?;
        Ok(StmtKind::Return(v))
    }
    fn throw_stmt(&mut self) -> R<StmtKind> {
        self.next()?;
        if self.nl {
            return self.fail("no line break is allowed between 'throw' and its expression");
        }
        let v = self.expr(true)?;
        self.semi()?;
        Ok(StmtKind::Throw(v))
    }
    fn try_stmt(&mut self) -> R<StmtKind> {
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
        Ok(StmtKind::Try(b, c, f))
    }
    fn switch_stmt(&mut self) -> R<StmtKind> {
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
            while !(self.is("}") || self.is_word("case") || self.is_word("default") || self.t == Token::Eof) {
                b.push(self.stmt()?);
            }
            cases.push((c, b));
        }
        Ok(StmtKind::Switch(v, cases))
    }
    fn expr_stmt(&mut self) -> R<StmtKind> {
        let e = self.expr(true)?;
        self.semi()?;
        Ok(StmtKind::Expr(e))
    }
    fn fn_decl(&mut self, from: u32, is_async: bool) -> R<StmtKind> {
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
        Ok(StmtKind::Func(f))
    }
    fn decls(&mut self, k: Decl, allow_in: bool) -> R<StmtKind> {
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
                return Ok(StmtKind::Var(k, v));
            }
        }
    }
    fn for_stmt(&mut self) -> R<StmtKind> {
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
                StmtKind::Expr(self.expr(false)?)
            };
            let of = self.is_word("of");
            if of || self.is_word("in") {
                self.next()?;
                let (k, p) = match s {
                    StmtKind::Var(k, mut v) if v.len() == 1 => (Some(k), v.pop().unwrap().0),
                    StmtKind::Expr(e) => (None, self.to_pat(e)?),
                    _ => return self.fail("invalid for-in/of left-hand side"),
                };
                let e = if of { self.assign(true)? } else { self.expr(true)? };
                if !self.is(")") {
                    return self.fail("missing ) after for-loop control");
                }
                self.next()?;
                return Ok(StmtKind::Each(k, p, e, Box::new(self.stmt()?), of));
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
        Ok(StmtKind::For(init, c, u, Box::new(self.stmt()?)))
    }
}
