//! $sample: some documents by chance.
use crate::base::{chance, err::*, work::Mem};
use crate::types::bson::*;
use crate::pipeline::{env::Env, stage::{Sink, Stage, Step}, stages::sort::Sorting};

/// The option with which a shard gives each document the chance it was drawn by, in the field that this names. In the order of
/// these numbers the documents of several shards are one sample of all their documents.
use crate::language::acc_parse::unheard;
pub const DRAWN: &str = "$_drawn";

/// Puts all documents in an order by chance, of which it gives the first ones.
#[derive(Clone)]
pub struct Sample {
    pub(in crate::pipeline) size: usize,
    docs: Sorting,
    pub(in crate::pipeline) drawn: Option<String>,
    /// How many documents they are drawn from.
    of: u64,
    /// That many, and those that come are drawn already.
    pub(in crate::pipeline) known: Option<u64>,
}
impl Step for Sample {
    fn slow(&self) -> bool {
        false
    }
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
        self.of += 1;
        self.docs.add(&chance::random_u64().to_be_bytes(), doc, mem, env)?;
        Ok(true)
    }
    fn end(&mut self, mem: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        let docs = std::mem::replace(&mut self.docs, Sorting::new(self.size));
        let Some(f) = &self.drawn else { return docs.give(mem, sink, env) };
        // as if each of them all had a number by chance, and these were the least, in their order
        let (mut left, mut at) = (self.known.unwrap_or(self.of), 0.0);
        docs.give(
            mem,
            &mut |d, env| {
                at -= (1.0 - chance::random()).ln() / left.max(1) as f64;
                left = left.saturating_sub(1);
                let d = doc(|o| {
                    iter(d).for_each(|e| o.el(&e));
                    o.f64(f, at);
                });
                sink(&d, env)
            },
            env,
        )
    }
}

pub(in crate::pipeline) fn sample(e: &El) -> Res<Stage> {
    if e.t != DOC {
        return err(28745, "the $sample stage specification must be an object");
    }
    let (mut size, mut drawn) = (None, None);
    for x in iter(e.v) {
        match key_str(x.key)? {
            "size" if !x.is_num() => return err(28746, "size argument to $sample must be a number"),
            // fractions are cut off and what does not fit is the largest number
            "size" => size = Some(x.whole()),
            DRAWN if x.t == STR && !unheard(x.key) => drawn = x.as_str().map(str::to_string),
            k => return err(28748, format!("unrecognized option to $sample: {k}")),
        }
    }
    match size {
        None => err(28749, "$sample stage must specify a size"),
        Some(n) if n > 0 => Ok(Stage::of(Sample { size: n as usize, docs: Sorting::new(n as usize), drawn, of: 0, known: None })),
        _ => err(28747, "size argument to $sample must be a positive integer"),
    }
}
