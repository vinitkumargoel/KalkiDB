//! Reads expressions.
use crate::scripts::parse::arrow::{arrow_after, past};
use crate::scripts::parse::lex::{Token, id_part, id_start};
use crate::scripts::parse::tree::{Bin, Expr, Fun, Logic, Name, Node, Set, Stmt, StmtKind, Text, Un};
use crate::scripts::parse::{Bad, Ctx, Parser, R, RESERVED};
use std::rc::Rc;

impl<'a> Parser<'a> {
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
        Ok(Node { pos, e: Expr::Seq(v) })
    }
    fn spread(&mut self) -> R<Node> {
        let pos = self.at;
        self.next()?;
        Ok(Node { pos, e: Expr::Spread(Box::new(self.assign(true)?)) })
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
            Some(Node { e: Expr::Seq(v), .. }) => v,
            Some(x) => vec![x],
        };
        let many = list.len();
        for (i, x) in list.into_iter().enumerate() {
            match x.e {
                Expr::Spread(x) if i + 1 == many => f.rest = Some(self.to_pat(*x)?),
                Expr::Set(Set::Plain, a, b) => f.params.push((self.to_pat(*a)?, Some(*b))),
                Expr::SetPat(p, b) => f.params.push((*p, Some(*b))),
                Expr::Paren(_) | Expr::Dot(..) | Expr::Index(..) => return self.fail("invalid arrow-function parameters"),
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
            f.body = vec![Stmt { pos: e.pos, s: StmtKind::Return(Some(e)) }];
        }
        f.src = (from, self.end);
        self.depth -= 1;
        Ok(Node { pos: from, e: Expr::Func(Rc::new(self.close(f))) })
    }
    pub(super) fn assign(&mut self, allow_in: bool) -> R<Node> {
        self.deeper()?;
        let e = self.assignment(allow_in)?;
        self.depth -= 1;
        Ok(e)
    }
    fn assignment(&mut self, allow_in: bool) -> R<Node> {
        let pos = self.at;
        let mark = (self.funs.last().unwrap().refs.len(), self.captured.len());
        if self.is_word("yield") && self.funs.last().unwrap().gener {
            self.next()?;
            let all = !self.nl && self.eat("*")?;
            let none = self.nl && !all || matches!(self.t, Token::P(")" | "]" | "}" | "," | ";" | ":")) || self.t == Token::Eof || self.is_word("in");
            let v = if none { None } else { Some(Box::new(self.assign(allow_in)?)) };
            return Ok(Node { pos, e: Expr::Yield(v, all) });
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
                return self.arrow(Some(Node { pos: at, e: Expr::Name(n) }), pos, mark, true);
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
            let ok = matches!(e.e, Expr::Name(_) | Expr::Paren(_));
            if !ok {
                return self.fail("invalid arrow-function parameters");
            }
            let e = if let Expr::Paren(x) = e.e { *x } else { e };
            return self.arrow(Some(e), pos, mark, false);
        }
        let Token::P(p) = self.t else { return Ok(e) };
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
        if k == Set::Plain && matches!(e.e, Expr::Arr(_) | Expr::Obj(_)) {
            let p = self.to_pat(e)?;
            self.next()?;
            let v = self.assign(allow_in)?;
            return Ok(Node { pos, e: Expr::SetPat(Box::new(p), Box::new(v)) });
        }
        let e = self.target(e, "invalid assignment left-hand side")?;
        self.next()?;
        let v = self.assign(allow_in)?;
        Ok(Node { pos, e: Expr::Set(k, Box::new(e), Box::new(v)) })
    }
    /// Checks that something can be assigned to.
    fn target(&self, mut e: Node, msg: &str) -> R<Node> {
        while let Expr::Paren(x) = e.e {
            e = *x;
        }
        match &e.e {
            Expr::Name(n) if self.strict() && matches!(self.text(*n), "eval" | "arguments") => self.fail(format!("'{}' can't be defined or assigned to in strict mode code", self.text(*n))),
            Expr::Name(_) | Expr::Dot(..) | Expr::Index(..) => Ok(e),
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
        Ok(Node { pos, e: Expr::Cond(Box::new([c, a, b])) })
    }
    fn operator(&self, allow_in: bool) -> Option<(u8, Set)> {
        let b = |l, x| Some((l, Set::Bin(x)));
        match &self.t {
            Token::P(p) => match *p {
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
            Token::Id(n, true) => match self.text(*n) {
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
            if l == 12 && matches!(a.e, Expr::Un(..)) {
                return self.fail("unparenthesized unary expression can't appear on the left-hand side of '**'");
            }
            self.next()?;
            self.deeper()?;
            let b = self.binary(if l == 12 { 11 } else { l }, allow_in)?;
            self.depth -= 1;
            let mixed = |n: &Node| matches!(n.e, Expr::Logic(Logic::And | Logic::Or, ..));
            if k == Set::Logic(Logic::Nullish) && (mixed(&a) || mixed(&b)) || matches!(k, Set::Logic(Logic::And | Logic::Or)) && matches!(a.e, Expr::Logic(Logic::Nullish, ..)) {
                return self.fail("cannot use `??` unparenthesized within `||` and `&&` expressions");
            }
            let (a2, b) = (Box::new(a), Box::new(b));
            a = Node {
                pos,
                e: match k {
                    Set::Bin(k) => Expr::Bin(k, a2, b),
                    Set::Logic(k) => Expr::Logic(k, a2, b),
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
            Token::P("-") => Some(Un::Neg),
            Token::P("+") => Some(Un::Plus),
            Token::P("!") => Some(Un::Not),
            Token::P("~") => Some(Un::BitNot),
            Token::Id(n, true) => match self.text(*n) {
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
            if k == Un::Delete && self.strict() && matches!(x.e, Expr::Name(_)) {
                return self.fail("applying the 'delete' operator to an unqualified name is deprecated");
            }
            return Ok(Node { pos, e: Expr::Un(k, Box::new(x)) });
        }
        if self.is("++") || self.is("--") {
            let inc = self.is("++");
            self.deeper()?;
            self.next()?;
            let x = self.unary()?;
            self.depth -= 1;
            let x = self.target(x, "invalid increment/decrement operand")?;
            return Ok(Node { pos, e: Expr::Step(inc, true, Box::new(x)) });
        }
        if self.is_word("await") && self.funs.last().unwrap().is_async {
            self.deeper()?;
            self.next()?;
            let x = self.unary()?;
            self.depth -= 1;
            return Ok(Node { pos, e: Expr::Await(Box::new(x)) });
        }
        if self.shell && self.is_word("await") && self.ahead(true).starts_with(|c| id_start(c) || matches!(c, '(' | '[' | '{' | '\'' | '"' | '`') || c.is_ascii_digit()) {
            let f = self.name("__await");
            self.used(f);
            self.deeper()?;
            self.next()?;
            let x = self.unary()?;
            self.depth -= 1;
            return Ok(Node { pos, e: Expr::Call(Box::new(Node { pos, e: Expr::Name(f) }), vec![x], false, pos) });
        }
        let x = self.postfix()?;
        if (self.is("++") || self.is("--")) && !self.nl {
            let inc = self.is("++");
            let x = self.target(x, "invalid increment/decrement operand")?;
            self.next()?;
            return Ok(Node { pos, e: Expr::Step(inc, false, Box::new(x)) });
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
    pub(super) fn postfix(&mut self) -> R<Node> {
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
                e = Node { pos, e: Expr::Call(Box::new(e), a, opt, at) };
            } else if self.is("[") {
                e = self.index(e, pos, opt)?;
            } else if opt || self.is(".") {
                if !opt {
                    self.next()?;
                }
                let at = self.at;
                let n = self.member()?;
                e = Node { pos, e: Expr::Dot(Box::new(e), n, opt, at) };
            } else if let Token::Tpl(..) = &self.t {
                if chain {
                    return self.fail("tagged template cannot be used with optional chain");
                }
                let (t, v) = self.tpl_rest()?;
                e = Node { pos, e: Expr::Tagged(Box::new(e), t, v) };
            } else {
                break;
            }
        }
        self.low = self.low.max(low);
        Ok(if chain { Node { pos, e: Expr::Chain(Box::new(e)) } } else { e })
    }
    fn member(&mut self) -> R<Name> {
        match self.t {
            Token::Id(n, _) | Token::Private(n) => {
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
        Ok(Node { pos, e: Expr::Index(Box::new(e), Box::new(k), opt) })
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
            return Ok(Node { pos, e: Expr::NewTarget });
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
                e = Node { pos: at, e: Expr::Dot(Box::new(e), n, false, p) };
            } else {
                break;
            }
        }
        self.low = self.low.max(low);
        self.depth -= 1;
        let a = if self.is("(") { self.args()? } else { vec![] };
        Ok(Node { pos, e: Expr::New(Box::new(e), a) })
    }
    #[allow(clippy::type_complexity)]
    fn tpl_rest(&mut self) -> R<(Vec<(Option<Text>, Text)>, Vec<Node>)> {
        let (mut t, mut v) = (vec![], vec![]);
        loop {
            let Token::Tpl(c, r, end) = self.t.clone() else { unreachable!() };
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
            Token::Num(d) => {
                self.next()?;
                Expr::Num(d)
            }
            Token::Big(d) => {
                self.next()?;
                Expr::Big(d)
            }
            Token::Str(s) => {
                self.next()?;
                Expr::Str(s)
            }
            Token::Regex(b, f) => {
                self.next()?;
                Expr::Regex(b, f)
            }
            Token::Tpl(..) => {
                let (t, v) = self.tpl_rest()?;
                Expr::Tpl(t, v)
            }
            Token::P("(") => {
                self.next()?;
                let x = if self.is("...") { self.spread()? } else { self.expr(true)? };
                if !self.is(")") {
                    return self.fail("missing ) in parenthetical");
                }
                self.next()?;
                Expr::Paren(Box::new(x))
            }
            Token::P("[") => self.array()?,
            Token::P("{") => Expr::Obj(self.object()?),
            Token::P("/" | "/=") => {
                self.i = pos as usize;
                self.t = self.regex()?;
                return self.primary();
            }
            Token::Private(n) => {
                self.next()?;
                if !self.is_word("in") {
                    return self.fail("illegal character U+0023");
                }
                Expr::Str(Text::new(self.text(n)))
            }
            Token::Id(n, plain) => return self.word(pos, n, plain),
            _ => return self.fail(format!("expected expression, got {}", self.show())),
        };
        Ok(Node { pos, e })
    }
    fn array(&mut self) -> R<Expr> {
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
        Ok(Expr::Arr(v))
    }
    /// A name, or a word that starts or is an expression. `plain`: it is written without escapes.
    fn word(&mut self, pos: u32, n: Name, plain: bool) -> R<Node> {
        let word = self.names[n as usize].clone();
        let e = match &word[..] {
            "function" => return self.fn_expr(pos, false),
            "async" if plain && self.is_async_fn() => {
                self.next()?;
                return self.fn_expr(pos, true);
            }
            "class" => {
                let c = self.class()?;
                return Ok(Node { pos, e: Expr::Class(Box::new(c)) });
            }
            "this" => {
                self.next()?;
                Expr::This
            }
            "super" => {
                self.next()?;
                if !(self.is("(") || self.is(".") || self.is("[")) {
                    return self.fail("unexpected token: keyword 'super'");
                }
                Expr::Super
            }
            "null" => {
                self.next()?;
                Expr::Null
            }
            "true" | "false" => {
                self.next()?;
                Expr::Bool(&word[..] == "true")
            }
            w if RESERVED.contains(&w) => return self.fail(format!("expected expression, got {}", self.show())),
            _ => {
                self.next()?;
                self.used(n);
                Expr::Name(n)
            }
        };
        Ok(Node { pos, e })
    }
    fn fn_expr(&mut self, pos: u32, is_async: bool) -> R<Node> {
        self.next()?;
        let gener = self.eat("*")?;
        let name = if self.is("(") || !matches!(self.t, Token::Id(..)) { None } else { Some(self.binding()?) };
        let f = self.function(Fun { name, gener, is_async, ..Default::default() }, pos)?;
        Ok(Node { pos, e: Expr::Func(f) })
    }
}
