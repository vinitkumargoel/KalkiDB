//! $changeStreamSplitLargeEvent: an event that is too large for one document comes in several.
use crate::base::{err::*, work::Mem};
use crate::pipeline::{env::Env, stage::{Sink, Step}, token::Token};
use crate::types::bson::*;

#[derive(Clone)]
pub struct Split {
    /// How many parts of the first event the client has already.
    pub(in crate::pipeline) skip: u32,
}
impl Step for Split {
    fn slow(&self) -> bool {
        false
    }
    fn copy(&self) -> Box<dyn Step> {
        Box::new(self.clone())
    }
    fn each(&mut self, doc: &[u8], _: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
        if doc.len() <= MAX_DOC {
            if self.skip > 0 {
                return err(CHANGE_STREAM_FATAL_ERROR, "Attempted to resume from a split event fragment, but the event in the resumed stream was not large enough to be split");
            }
            return sink(doc, env);
        }
        for part in split(doc, std::mem::take(&mut self.skip))? {
            if !sink(&part, env)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// Cuts an event that is too large for one document between its fields, leaving out the first parts.
fn split(event: &[u8], skip: u32) -> Res<Vec<Vec<u8>>> {
    let Some(token) = Token::of(event) else { return err(CHANGE_STREAM_FATAL_ERROR, "the event has no resume token") };
    let mut parts: Vec<Vec<El>> = vec![vec![]];
    let mut size = 0;
    let mut all: Vec<El> = iter(event).filter(|e| e.key != b"_id").collect();
    all.sort_by_key(|e| (e.key.len() + e.v.len(), e.key)); // small fields first, as MongoDB does
    for e in all {
        let n = e.key.len() + e.v.len() + 2;
        if size + n > MAX_DOC - 512 && !parts.last().unwrap().is_empty() {
            parts.push(vec![]);
            size = 0;
        }
        size += n;
        parts.last_mut().unwrap().push(e);
    }
    let of = parts.len();
    let make = |(i, p): (usize, &Vec<El>)| {
        doc(|o| {
            Token { fragment: i as u32 + 1, ..token }.put("_id", o);
            let d = o.begin_el(DOC, b"splitEvent");
            o.i32("fragment", i as i32 + 1);
            o.i32("of", of as i32);
            o.end(d);
            p.iter().for_each(|e| o.el(e));
        })
    };
    Ok(parts.iter().enumerate().skip(skip as usize).map(make).collect())
}
