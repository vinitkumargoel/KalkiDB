//! $sample: some documents by chance.
use crate::base::{chance, err::*, work::Mem};
use crate::types::bson::*;
use crate::pipeline::{env::Env, stage::{Sink, Stage, Step}, stages::sort::Sorting};

/// Puts all documents in an order by chance, of which it gives the first ones.
#[derive(Clone)]
pub struct Sample {
    pub(in crate::pipeline) size: usize,
    docs: Sorting,
}
impl Step for Sample {
    fn copy(&self) -> Box<dyn Step> {
        Box::new(self.clone())
    }
    fn spills(&self) -> bool {
        true
    }
    fn full(&self, mem: &mut Mem) -> bool {
        self.docs.full(mem)
    }
    fn each(&mut self, doc: &[u8], mem: &mut Mem, _: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
        self.docs.add(&chance::random_u64().to_be_bytes(), doc, mem, env)?;
        Ok(true)
    }
    fn end(&mut self, mem: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        std::mem::replace(&mut self.docs, Sorting::new(self.size)).give(mem, sink, env)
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
        Some(n) if n > 0 => Ok(Stage::of(Sample { size: n as usize, docs: Sorting::new(n as usize) })),
        _ => err(28747, "size argument to $sample must be a positive integer"),
    }
}
