//! Reads patterns, which take values apart, and makes them of expressions that turn out to be one.
use crate::scripts::parse::lex::Token;
use crate::scripts::parse::tree::{Expr, Name, Node, PKey, PKind, Pat, Set};
use crate::scripts::parse::{Bad, Parser, R, RESERVED};

impl<'a> Parser<'a> {
    pub(super) fn pattern(&mut self) -> R<Pat> {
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
            Pat::Arr(v, rest)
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
                let short = matches!(self.t, Token::Id(n, _) if !RESERVED.contains(&self.text(n)));
                let k = self.prop_key()?;
                let p = if self.eat(":")? {
                    self.pattern()?
                } else {
                    let (PKey::Name(n), true) = (&k, short) else { return self.fail("missing : after property id") };
                    Pat::To(Node { pos: at, e: Expr::Name(*n) })
                };
                let d = if self.eat("=")? { Some(self.assign(true)?) } else { None };
                v.push((k, p, d));
                if !self.is("}") {
                    self.want(",", "missing } after property list")?;
                }
            }
            self.next()?;
            Pat::Obj(v, rest)
        } else {
            let n = self.binding()?;
            if self.strict() && matches!(self.text(n), "eval" | "arguments") {
                return self.fail(format!("'{}' can't be defined or assigned to in strict mode code", self.text(n)));
            }
            self.used(n);
            Pat::To(Node { pos, e: Expr::Name(n) })
        };
        self.depth -= 1;
        Ok(p)
    }
    /// Reads an expression that turned out to be the target of an assignment as a pattern.
    pub(super) fn to_pat(&mut self, n: Node) -> R<Pat> {
        let bad = |s: &Self| Err(Bad { msg: "invalid destructuring target".into(), pos: s.at });
        let split = |s: &mut Self, x: Node| -> R<(Pat, Option<Node>)> {
            match x.e {
                Expr::Set(Set::Plain, a, b) => Ok((s.to_pat(*a)?, Some(*b))),
                Expr::SetPat(p, b) => Ok((*p, Some(*b))),
                _ => Ok((s.to_pat(x)?, None)),
            }
        };
        Ok(match n.e {
            Expr::Name(_) | Expr::Dot(..) | Expr::Index(..) => Pat::To(n),
            Expr::Paren(x) if matches!(x.e, Expr::Name(_) | Expr::Dot(..) | Expr::Index(..)) => Pat::To(*x),
            Expr::Arr(v) => {
                let (mut out, mut rest) = (vec![], None);
                let many = v.len();
                for (i, x) in v.into_iter().enumerate() {
                    match x {
                        None => out.push(None),
                        Some(Node { e: Expr::Spread(x), .. }) if i + 1 == many => rest = Some(Box::new(self.to_pat(*x)?)),
                        Some(x) => out.push(Some(split(self, x)?)),
                    }
                }
                Pat::Arr(out, rest)
            }
            Expr::Obj(v) => {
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
                Pat::Obj(out, rest)
            }
            _ => return bad(self),
        })
    }
}
/// Names a pattern declares.
pub fn bound(p: &Pat, out: &mut Vec<Name>) {
    match p {
        Pat::To(Node { e: Expr::Name(n), .. }) => out.push(*n),
        Pat::To(_) => {}
        Pat::Arr(v, r) => {
            v.iter().flatten().for_each(|x| bound(&x.0, out));
            r.iter().for_each(|x| bound(x, out));
        }
        Pat::Obj(v, r) => {
            v.iter().for_each(|x| bound(&x.1, out));
            r.iter().for_each(|x| bound(x, out));
        }
    }
}
