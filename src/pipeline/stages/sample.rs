//! $sample: some documents by chance.
use crate::base::{chance, err::*, work::Mem};
use crate::types::bson::*;
use crate::language::meta;
use crate::pipeline::{docs::held, env::Env, stage::{Sink, Stage, Step}};

#[derive(Clone)]
pub struct Sample {
    pub(in crate::pipeline) size: usize,
    docs: Vec<Vec<u8>>,
    seen: u64,
}
impl Step for Sample {
    fn copy(&self) -> Box<dyn Step> {
        Box::new(self.clone())
    }
    fn each(&mut self, doc: &[u8], mem: &mut Mem, _: &mut Sink, _: &mut Option<Env>) -> Res<bool> {
        self.seen += 1;
        if self.docs.len() < self.size {
            mem.grow(doc.len() as isize + 24)?;
            self.docs.push(held(doc));
        } else {
            // each one that comes has the same chance to be among them in the end
            let i = chance::random_u64() % self.seen;
            if let Some(x) = self.docs.get_mut(i as usize) {
                mem.grow(doc.len() as isize - x.len() as isize)?;
                *x = held(doc);
            }
        }
        Ok(true)
    }
    fn end(&mut self, _: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        let mut v = std::mem::take(&mut self.docs);
        for i in (1..v.len()).rev() {
            v.swap(i, (chance::random_u64() % (i as u64 + 1)) as usize);
        }
        for x in v {
            if !meta::give(&x, |d| sink(d, env))? {
                break;
            }
        }
        Ok(())
    }
}

pub(in crate::pipeline) fn sample(e: &El) -> Res<Stage> {
    if e.t != DOC {
        return err(28745, "the $sample stage specification must be an object");
    }
    let mut size = None;
    for x in iter(e.v) {
        match key_str(x.key)? {
            "size" if !x.is_num() => return err(28746, "size argument to $sample must be a number"),
            // fractions are cut off and what does not fit is the largest number
            "size" => size = Some(x.whole()),
            k => return err(28748, format!("unrecognized option to $sample: {k}")),
        }
    }
    match size {
        None => err(28749, "$sample stage must specify a size"),
        Some(n) if n > 0 => Ok(Stage::of(Sample { size: n as usize, docs: vec![], seen: 0 })),
        _ => err(28747, "size argument to $sample must be a positive integer"),
    }
}
