//! Expressions in words, for messages that say what went wrong with what.
use crate::scripts::compile::Comp;
use crate::scripts::number_text;
use crate::scripts::parse::tree::{Bin, Expr, Node, Text, Un};

/// The most a message spells out of one expression. A function or a string is as long as the script makes it, and nested
/// calls would keep a copy of it for every level.
const SPELLED: usize = 1000;

/// Adds as much of `s` as still fits.
fn clip(o: &mut String, s: &str) {
    o.push_str(&s[..s.floor_char_boundary(SPELLED.saturating_sub(o.len()))]);
}

fn id_like(s: &str) -> bool {
    !s.is_empty() && !s.as_bytes()[0].is_ascii_digit() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
}
/// A text in quotes, with everything outside of ASCII as escapes.
fn quoted(t: &Text, o: &mut String) {
    o.push('"');
    for c in t.string().encode_utf16() {
        if o.len() >= SPELLED {
            break;
        }
        match c {
            32..127 => o.push(c as u8 as char),
            _ => o.push_str(&format!("\\u{c:04X}")),
        }
    }
    o.push('"');
}
/// How an operator between two values is written.
fn sign(k: Bin) -> &'static str {
    match k {
        Bin::Add => "+",
        Bin::Sub => "-",
        Bin::Mul => "*",
        Bin::Div => "/",
        Bin::Mod => "%",
        Bin::Exp => "**",
        Bin::And => "&",
        Bin::Or => "|",
        Bin::Xor => "^",
        Bin::Shl => "<<",
        Bin::Shr => ">>",
        Bin::Ushr => ">>>",
        Bin::Lt => "<",
        Bin::Le => "<=",
        Bin::Gt => ">",
        Bin::Ge => ">=",
        Bin::Eq => "==",
        Bin::Ne => "!=",
        Bin::Seq => "===",
        Bin::Sne => "!==",
        Bin::In => "in",
        Bin::Inst => "instanceof",
    }
}
impl<'f> Comp<'f> {
    /// Says what the next instruction works on.
    pub(super) fn describe(&mut self, n: &Node) {
        let mut s = String::new();
        self.desc(n, &mut s, 0);
        let at = self.here();
        self.f().code.desc.push((at, s.into()));
    }
    /// An expression as SpiderMonkey spells it in messages.
    fn desc(&self, n: &Node, o: &mut String, depth: u32) {
        let other = "(intermediate value)";
        if depth > 8 || o.len() > 200 {
            return o.push_str(other);
        }
        match &n.e {
            Expr::Name(x) => clip(
                o,
                match &*self.names[*x as usize] {
                    "NaN" | "Infinity" => other,
                    n => n,
                },
            ),
            Expr::This => o.push_str("this"),
            Expr::Super => o.push_str("super"),
            Expr::Null => o.push_str("null"),
            Expr::Bool(b) => o.push_str(if *b { "true" } else { "false" }),
            Expr::Num(d) => o.push_str(&if d.fract() == 0.0 { number_text::show(*d) } else { other.into() }),
            Expr::Un(Un::Neg, x) if matches!(x.e, Expr::Num(d) if d.fract() == 0.0) => {
                o.push('-');
                self.desc(x, o, depth + 1);
            }
            Expr::Big(_) => o.push_str("[bigint]"),
            Expr::Regex(s, f) => clip(o, &format!("/{s}/{f}")),
            Expr::Str(t) => quoted(t, o),
            Expr::Paren(x) | Expr::Chain(x) => self.desc(x, o, depth),
            Expr::Seq(v) => self.desc(&v[v.len() - 1], o, depth),
            Expr::Arr(v) => o.push_str(if v.is_empty() { "[]" } else { "[...]" }),
            Expr::Func(f) if depth == 0 => clip(o, self.src.get(f.src.0 as usize..f.src.1 as usize).unwrap_or(other)),
            Expr::Obj(v) if v.is_empty() && depth == 0 => o.push_str("({})"),
            Expr::Dot(x, k, ..) => {
                self.desc(x, o, depth + 1);
                o.push('.');
                clip(o, &self.names[*k as usize]);
            }
            Expr::Index(x, k, _) => {
                self.desc(x, o, depth + 1);
                match &k.e {
                    Expr::Str(t) if id_like(&t.string()) => clip(o, &format!(".{}", t.string())),
                    Expr::Str(t) => clip(o, &format!("['{}']", t.string())),
                    _ => {
                        o.push('[');
                        self.desc(k, o, depth + 1);
                        o.push(']');
                    }
                }
            }
            Expr::Call(x, a, ..) => {
                self.desc(x, o, depth + 1);
                o.push_str(if a.is_empty() { "()" } else { "(...)" });
            }
            Expr::New(x, a) => {
                o.push_str("(new ");
                self.desc(x, o, depth + 1);
                o.push_str(if a.is_empty() { "())" } else { "(...))" });
            }
            Expr::Un(k, x) => {
                let w = match k {
                    Un::Neg => "-",
                    Un::Plus => "+",
                    Un::Not => "!",
                    Un::BitNot => "~",
                    Un::Typeof => "typeof ",
                    Un::Void => "void ",
                    Un::Delete => return o.push_str(other),
                };
                o.push('(');
                o.push_str(w);
                self.desc(x, o, depth + 1);
                o.push(')');
            }
            Expr::Bin(k, a, b) => {
                o.push('(');
                self.desc(a, o, depth + 1);
                o.push_str(&format!(" {} ", sign(*k)));
                self.desc(b, o, depth + 1);
                o.push(')');
            }
            _ => o.push_str(other),
        }
    }
}
