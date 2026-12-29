//! What the shards have answered to a stage of a router, for as long as a batch takes, and which pipelines may answer something else each time.
use crate::base::{err::*, work::{self, Mem}};
use std::collections::HashMap;

/// What the shards have answered since the batch began, by all that a document has to do with the answer.
#[derive(Default)]
pub struct Memo {
    list: HashMap<Vec<u8>, Vec<u8>>,
    mem: Mem,
    /// The command that asked: a client that asks for more sees what was written before.
    by: u64,
}
/// A memo that would take more starts over.
pub(super) const MEMO: usize = 1 << 20;
impl Memo {
    pub fn get(&mut self, k: &[u8]) -> Res<Option<Vec<u8>>> {
        if self.by != work::serial() {
            *self = Memo { by: work::serial(), ..Memo::default() };
        }
        let Some(d) = self.list.get(k) else { return Ok(None) };
        work::spend(d.len() / 64)?;
        Ok(Some(d.clone()))
    }
    pub fn keep(&mut self, k: Vec<u8>, docs: &[u8]) {
        let n = k.len() + docs.len() + 100;
        if n > MEMO {
            return;
        }
        if self.mem.held() + n > MEMO {
            self.list.clear();
            let _ = self.mem.set(0);
        }
        if self.mem.add(n).is_ok() {
            self.list.insert(k, docs.to_vec());
        } else {
            *self = Memo::default();
        }
    }
}
/// Stages, operators and values that may be something else each time, with the zero that ends a name.
pub(super) const FICKLE: [&str; 22] = [
    "$rand\0",
    "randVal\0",
    "$sample\0",
    "$sampleRate\0",
    "$createObjectId\0",
    "$createUUID\0",
    "$function\0",
    "$accumulator\0",
    "$where\0",
    "$out\0",
    "$merge\0",
    "$collStats\0",
    "$indexStats\0",
    "$planCacheStats\0",
    "$currentOp\0",
    "$queryStats\0",
    "$querySettings\0",
    "$listSessions\0",
    "$listLocalSessions\0",
    "$listCatalog\0",
    "$listClusterCatalog\0",
    "$shardedDataDistribution\0",
];
/// May a pipeline give something else when it runs again on the same documents? Views in it are not known here: who reads them
/// tells `work::vary`.
pub fn fickle(p: &[u8]) -> bool {
    FICKLE.iter().any(|w| p.windows(w.len()).any(|x| x == w.as_bytes()))
}
