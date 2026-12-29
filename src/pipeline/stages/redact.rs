//! $redact: an expression decides for a document, and for those inside it, whether to keep them, drop them or look further.
use crate::pipeline::{docs::shown, env::Env, stage::{Sink, Step}};
use crate::types::bson::*;
use crate::base::err::*;
use crate::language::expr::{self, Ex};
use crate::base::work::{self, Mem};

#[derive(Clone)]
pub struct Redact(Ex);

impl Redact {
    pub fn parse(e: &El) -> Res<Redact> {
        Ok(Redact(expr::apart(|| expr::parse(e))?))
    }
    /// Writes what is left of a document. False: nothing is, not even an empty one.
    fn doc(&self, d: &[u8], root: &[u8], o: &mut Vec<u8>) -> Res<bool> {
        work::spend(4)?;
        // scores are not passed on to it, as in MongoDB
        let v = crate::language::meta::with(vec![], || self.0.run_within(d, root))?;
        match v.el().as_str() {
            Some("keep") => o.extend_from_slice(d),
            Some("prune") => return Ok(false),
            Some("descend") => {
                let start = o.begin();
                for e in iter(d) {
                    self.value(&e, e.key, root, o)?;
                }
                o.end(start);
            }
            _ => {
                return err(17053, format!("$redact's expression should not return anything aside from the variables $$KEEP, $$DESCEND, and $$PRUNE, but returned {}", shown(&v.el())));
            }
        }
        Ok(true)
    }
    fn value(&self, e: &El, key: &[u8], root: &[u8], o: &mut Vec<u8>) -> Res<bool> {
        let at = o.len();
        match e.t {
            DOC => {
                o.raw(DOC, key, &[]);
                if !self.doc(e.v, root, o)? {
                    o.truncate(at);
                    return Ok(false);
                }
            }
            ARRAY => {
                let a = o.begin_el(ARRAY, key);
                let mut n = 0;
                for x in iter(e.v) {
                    n += self.value(&x, &idx(n), root, o)? as usize;
                }
                o.end(a);
            }
            _ => o.raw(e.t, key, e.v),
        }
        Ok(true)
    }
}
impl Step for Redact {
    fn takes_away(&self) -> bool {
        true
    }
    fn copy(&self) -> Box<dyn Step> {
        Box::new(self.clone())
    }
    fn bind(&mut self, vars: &[(String, V<'static>)]) {
        self.0.bind(vars);
    }
    fn each(&mut self, doc: &[u8], _: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
        let mut o = Vec::with_capacity(doc.len());
        if self.doc(doc, doc, &mut o)? { sink(&o, env) } else { Ok(true) }
    }
}
