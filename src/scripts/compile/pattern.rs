//! Compiles patterns, which take a value apart.
use crate::scripts::compile::code::Op;
use crate::scripts::compile::{Comp, R};
use crate::scripts::parse::Bad;
use crate::scripts::parse::tree::{E, Name, Node, PKey, Pat};

impl<'f> Comp<'f> {
    pub(super) fn default(&mut self, d: &'f Option<Node>, hint: Option<Name>) -> R<()> {
        if let Some(d) = d {
            let j = self.emit(Op::JmpDef(0));
            self.named(d, hint)?;
            self.land(j);
        }
        Ok(())
    }
    /// Takes the top of the stack apart. `init`: the pattern declares its names.
    pub(super) fn pattern(&mut self, p: &'f Pat, init: bool) -> R<()> {
        match p {
            Pat::To(n) => match &n.e {
                E::Name(x) => {
                    self.store(*x, init);
                    self.emit(Op::Pop);
                }
                E::Dot(o, k, ..) if !matches!(o.e, E::Super) => {
                    self.expr(o)?;
                    self.emit(Op::Swap);
                    self.describe(o);
                    self.emit(Op::SetProp(*k));
                    self.emit(Op::Pop);
                }
                E::Index(o, k, _) if !matches!(o.e, E::Super) => {
                    let t = self.slot()?;
                    self.emit(Op::Put(t));
                    self.expr(o)?;
                    self.expr(k)?;
                    self.emit(Op::Get(t));
                    self.describe(o);
                    self.emit(Op::SetElem);
                    self.emit(Op::Pop);
                }
                _ => return Err(Bad { msg: "invalid destructuring target".into(), pos: n.pos }),
            },
            Pat::Arr(v, rest) => {
                let t = self.slot()?;
                self.emit(Op::GetIter(t));
                for x in v {
                    self.emit(Op::IterStep(t));
                    match x {
                        None => {
                            self.emit(Op::Pop);
                        }
                        Some((p, d)) => {
                            self.default(d, target_name(p))?;
                            self.pattern(p, init)?;
                        }
                    }
                }
                if let Some(r) = rest {
                    self.emit(Op::IterRest(t));
                    self.pattern(r, init)?;
                }
                self.emit(Op::IterClose(t));
            }
            Pat::Obj(v, rest) => {
                let from = {
                    let at = self.here();
                    let c = &self.f().code;
                    c.desc.last().filter(|d| d.0 == at).map(|d| d.1.clone())
                };
                self.emit(Op::NeedObj);
                let mut keys = vec![];
                for (k, p, d) in v {
                    self.emit(Op::Dup);
                    match k {
                        PKey::Name(n) | PKey::Private(n) => {
                            self.emit(Op::GetProp(*n));
                            if rest.is_some() {
                                keys.push(Err(*n));
                            }
                        }
                        PKey::Expr(e) => {
                            self.expr(e)?;
                            self.emit(Op::ToKey);
                            if rest.is_some() {
                                let t = self.slot()?;
                                self.emit(Op::Set(t));
                                keys.push(Ok(t));
                            }
                            self.emit(Op::GetElem);
                        }
                    }
                    self.default(d, target_name(p))?;
                    if let (Pat::Obj(..), PKey::Name(n)) = (p, k) {
                        let at = self.here();
                        let s = format!("{}.{}", from.as_deref().unwrap_or("(intermediate value)"), self.names[*n as usize]);
                        self.f().code.desc.push((at, s.into()));
                    }
                    self.pattern(p, init)?;
                }
                if let Some(r) = rest {
                    let n = keys.len() as u32;
                    for k in keys {
                        match k {
                            Ok(t) => {
                                self.emit(Op::Get(t));
                            }
                            Err(n) => {
                                self.push_name(n);
                            }
                        }
                    }
                    self.emit(Op::ObjRest(n));
                    self.pattern(r, init)?;
                }
                self.emit(Op::Pop);
            }
        }
        Ok(())
    }
}
/// The name a function assigned through this pattern gets.
pub(super) fn target_name(p: &Pat) -> Option<Name> {
    if let Pat::To(Node { e: E::Name(n), .. }) = p { Some(*n) } else { None }
}
