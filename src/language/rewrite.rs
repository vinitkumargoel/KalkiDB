//! What makes one document of another by itself: `$project`, `$set`, `$unset` and `$replaceRoot`. They are stages of pipelines, and all
//! that the pipeline of an update can have.
use crate::base::{err::*, work};
use crate::language::{expr::{Ctx, Ex}, project::Proj, query::M};
use crate::types::{bson::*, show};

#[derive(Clone)]
pub enum Rewrite {
    Project(Proj),
    /// The expression, and what messages call it.
    Root(Ex, &'static str),
}
impl Rewrite {
    pub fn bind(&mut self, vars: &[(String, V<'static>)]) {
        match self {
            Rewrite::Project(p) => p.bind(vars),
            Rewrite::Root(e, _) => e.bind(vars),
        }
    }
    /// See `Ex::load`.
    pub fn load(&self) -> usize {
        match self {
            Rewrite::Project(p) => p.load(),
            Rewrite::Root(e, _) => e.load(),
        }
    }
    fn apply(&self, doc: &[u8]) -> Res<Vec<u8>> {
        match self {
            Rewrite::Project(p) => {
                let mut o = Vec::with_capacity(doc.len() + 64);
                p.apply(doc, &M::True, &mut o)?;
                Ok(o)
            }
            Rewrite::Root(e, what) => {
                let v = e.run(doc)?;
                if v.t != DOC {
                    return err(NO_ROOT, no_root(&v, what, doc));
                }
                made(&v.b)?;
                Ok(v.b.into_owned())
            }
        }
    }
}
/// The document that they make one after the other, without an _id if they drop it.
pub fn rewritten(all: &[Rewrite], old: &[u8]) -> Res<Vec<u8>> {
    let mut d = old.to_vec();
    for r in all {
        d = r.apply(&d)?;
    }
    Ok(d)
}
/// Looks at a document a stage made: later stages and clients must be able to handle it.
pub fn made(doc: &[u8]) -> Res<()> {
    work::spend(doc.len() / 64 + 1)?;
    work::large(doc.len())?;
    if runs_deep(doc) {
        return err(OVERFLOW, "cannot convert document to BSON because it exceeds the limit of 200 levels of nesting");
    }
    Ok(())
}
/// The document that takes this one's place.
pub fn evaluated<'a>(e: &'a Ex, what: &str, doc: &'a [u8]) -> Res<V<'a>> {
    let v = e.eval(&Ctx::new(doc))?;
    if v.t != DOC {
        return not_root(&v, what, e, doc);
    }
    made(&v.b)?;
    Ok(v)
}
/// Shows the fields that the expression reads of the document.
fn not_root<T>(v: &V, what: &str, e: &Ex, doc: &[u8]) -> Res<T> {
    if what.is_empty() {
        return err(8105800, "Expression in $replaceRoot/$replaceWith must evaluate to an object");
    }
    let mut reads = vec![];
    if !e.deps(&mut reads) {
        return err(NO_ROOT, no_root(v, what, doc));
    }
    let mut o = vec![];
    let d = o.begin();
    iter(doc).filter(|x| reads.iter().any(|r| r.split('.').next().is_some_and(|r| r.as_bytes() == x.key))).for_each(|x| o.el(&x));
    o.end(d);
    err(NO_ROOT, no_root(v, what, &o))
}
const NO_ROOT: i32 = 40228;
fn no_root(v: &V, what: &str, doc: &[u8]) -> String {
    let from = shown(&El { t: DOC, key: b"", v: doc });
    format!("{what} must evaluate to an object, but resulting value was: {}. Type of resulting value: '{}'. Input document: {from}", shown(&v.el()), type_name(v.t))
}
/// A value as messages of running stages show it.
pub fn shown(e: &El) -> String {
    let list = |names: bool| {
        let one = |x: El| if names { format!("{}: {}", String::from_utf8_lossy(x.key), shown(&x)) } else { shown(&x) };
        iter(e.v).take(100).map(one).collect::<Vec<_>>().join(", ")
    };
    match e.t {
        MISSING => "MISSING".into(),
        CODEWS => {
            let (code, scope) = code_of(e);
            format!("CodeWScope(\"{}\", {})", String::from_utf8_lossy(code), shown(&scope))
        }
        DOC => format!("{{{}}}", list(true)),
        ARRAY => format!("[{}]", list(false)),
        DATE => crate::types::date_format::iso(e.millis(), "Z").unwrap_or_default(),
        _ => show::json(e),
    }
}
