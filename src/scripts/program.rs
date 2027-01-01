//! Code from text: functions as MongoDB takes them, stored code, eval, and programs of the shell.
use crate::base::err::*;
use crate::base::work;
use crate::scripts::compile::{self, compile};
use crate::scripts::library::Class;
use crate::scripts::parse::tree::{Expr, StmtKind};
use crate::scripts::parse::{Bad, MOST_TOKENS, Parser, TOKEN, TOO_LONG};
use crate::scripts::vm::value::DATA;
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::{Js, R, Stop};
use crate::types::bson::*;
use std::sync::Arc;

/// Makes a function of whatever is written in place of one: a function, an expression, or statements.
pub fn as_function(src: &str) -> Result<String, Bad> {
    let src = src.trim_end_matches(|c: char| c == ';' || c.is_whitespace());
    let mut p = Parser::new(src)?;
    let body = match p.program() {
        Ok(f) => f.body,
        Err(b) if b.msg == "function statement requires a name" => return Ok(src.into()),
        Err(b) if b.msg == "return not in function" => return Ok(format!("function() {{ {src} }}")),
        Err(b) => return Err(b),
    };
    Ok(match body.last() {
        None => return Err(Bad { msg: String::new(), pos: 0 }),
        Some(s) if matches!(&s.s, StmtKind::Expr(e) if matches!(&e.e, Expr::Func(f) if !f.arrow)) && body.len() == 1 => src.into(),
        Some(s) if matches!(s.s, StmtKind::Expr(_)) => format!("function() {{ {}return {} }}", &src[..s.pos as usize], &src[s.pos as usize..]),
        Some(s) if matches!(s.s, StmtKind::Func(_)) => src.into(),
        _ => format!("function() {{ {src} }}"),
    })
}
/// Adds what one document of system.js defines to the global variables that scripts see.
pub fn stored(doc: &[u8], scope: &mut Vec<u8>) -> Res<()> {
    let id = get(doc, b"_id").unwrap_or(El::MISSING);
    let Some(name) = id.as_str() else { return err(10209, format!("name has to be a string: _id: {}", crate::types::show::json(&El { key: b"", ..id }))) };
    let Some(v) = get(doc, b"value") else { return err(10210, "value has to be set") };
    match v.t {
        CODEWS => return err(4546000, format!("BSON type 'CodeWithScope' not supported in system.js scripts. As an alternative use 'Code'. Script _id value: '{name}'")),
        // code that cannot be read is left out
        CODE if as_function(&String::from_utf8_lossy(v.str_bytes())).ok().and_then(|t| compile(&t, false).ok()).is_none() => work::check()?,
        _ => scope.raw(v.t, name.as_bytes(), v.v),
    }
    Ok(())
}

/// Throws what is wrong with a program, if it was read to there and not given up.
fn mistake<T>(js: &mut Js, b: Bad) -> R<T> {
    work::check()?;
    if b.msg == TOO_LONG {
        return Err(js.vm.full());
    }
    js.throw(Class::SyntaxError, b.msg)
}
/// Sees to it that there is memory to read so much text with. What the program then keeps is counted when it is loaded.
fn room(js: &mut Js, len: usize) -> R<()> {
    let most = len.min(MOST_TOKENS) * TOKEN;
    if most > 1 << 20 {
        js.vm.fits(len)?;
        js.vm.mem.set(js.vm.bytes + most)?;
    }
    Ok(())
}
/// The value of an expression in text.
pub fn value_of(js: &mut Js, src: &str) -> R<Val> {
    js.work(src.len())?;
    room(js, src.len())?;
    match compile(src, false) {
        Ok((m, plain)) => {
            let m = js.load_module(&Arc::new(m))?;
            js.vm.rooted |= !plain;
            js.evaluate(m)
        }
        Err(b) => mistake(js, b),
    }
}
/// Stored code, as a function that can be called.
pub fn code_value(js: &mut Js, src: &str) -> R<Val> {
    match as_function(src) {
        Ok(t) => value_of(js, &t),
        Err(b) => mistake(js, b),
    }
}
/// eval: runs a program where it sees global variables only. Its value is that of the last statement, if that is an
/// expression.
pub fn eval(js: &mut Js, this: Val, src: &str) -> R<Val> {
    let text = src.trim_end_matches(|c: char| c == ';' || c.is_whitespace());
    room(js, text.len())?;
    let parsed = Parser::new(text).and_then(|mut p| p.program().map(|f| (f, p.solid)));
    let (body, solid) = match parsed {
        Ok((f, solid)) => (f.body, solid),
        Err(b) => return mistake(js, b),
    };
    let Some(last) = body.last() else { return Ok(Undef) };
    let at = last.pos as usize;
    let text = if matches!(last.s, StmtKind::Expr(_)) { format!("(function() {{ {}\nreturn (\n{}\n) }})", &text[..at], &text[at..solid]) } else { format!("(function() {{ {text}\n }})") };
    drop(body); // it may be large, and what runs now can come here again
    let f = value_of(js, &text)?;
    drop(text);
    js.call(f, this, &[])
}

/// Runs a program in the global scope, as a line typed into the shell is: what it declares stays. Its value is that of the last
/// statement that has one.
pub fn program(js: &mut Js, src: &str, hidden: bool) -> R<Val> {
    let (m, names) = match compile::compile_program(src, hidden) {
        Ok(m) => m,
        Err(b) => return mistake(js, b),
    };
    for n in names {
        let (k, g) = (js.key_from(&n), js.vm.global);
        if !js.has(g, k)? {
            js.define(g, k, Undef, DATA)?;
        }
    }
    let m = js.load_module(&Arc::new(m))?;
    js.vm.rooted = true;
    js.evaluate(m)
}
/// What promises have left to do.
pub fn settle(js: &mut Js) -> R<()> {
    while let Some([f, a]) = js.vm.jobs.pop_front() {
        match js.call(f, Undef, &[a]) {
            Err(e @ Stop::Fatal(_)) => return Err(e),
            _ => js.safe_point()?,
        }
    }
    Ok(())
}
/// Is a program that can't be read only not finished yet? `at` is where the reader gave up.
pub fn unfinished(src: &str, b: &Bad) -> bool {
    (b.pos as usize) >= src.trim_end().len() && b.msg != "unterminated regular expression literal" || b.msg.starts_with("unterminated comment") || b.msg.starts_with("`` literal")
}
