//! The buckets of a time series, for a pipeline that asks for them with `rawData`.
use crate::base::{err::*, work::Mem};
use crate::engine::exec::{Cursor, Query, Run};
use crate::language::query::M;
use crate::pipeline::{env::Env, feed::{Fed, Feed}};
use crate::storage::{bucket::{MOST, MOST_BYTES}, options::Series, store::{Coll, Db}};
use crate::types::bson::*;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// So many bytes of readings wait for others that belong into their buckets.
const WAITING: usize = 64 << 20;
/// About how much is made at once.
const AHEAD: usize = 1 << 20;

pub struct Buckets {
    c: Arc<Coll>,
    series: Series,
    cu: Cursor,
    /// Buckets that are being filled, by what their readings belong to and their window. Of each reading all bytes, one after the other.
    open: HashMap<Vec<u8>, (usize, Vec<u8>)>,
    size: usize,
    /// Those that are full.
    full: Vec<Vec<u8>>,
    /// The _ids that were given.
    ids: HashSet<u64>,
    mem: Mem,
}
impl Buckets {
    /// None: that is no time series. `m`: which readings to take.
    pub fn of(db: &Db, c: &Arc<Coll>, m: M, run: &mut Run) -> Res<Option<Buckets>> {
        let Some(series) = c.options().series.clone() else { return Ok(None) };
        let cu = Cursor::open(db, c.clone(), Query { filter: m, ..Default::default() }, run)?;
        Ok(Some(Buckets { c: c.clone(), series, cu, open: HashMap::new(), size: 0, full: vec![], ids: HashSet::new(), mem: Mem::default() }))
    }
}
impl Feed for Buckets {
    fn fill(&mut self, env: &mut Env, out: &mut Vec<u8>) -> Res<Fed> {
        let Buckets { c, series, cu, open, size, full, ids, mem } = self;
        if full.is_empty() && !cu.done {
            let (mut key, mut ready) = (vec![], 0);
            cu.each(env.db, env.run, &mut |_, d| {
                key.clear();
                key.extend_from_slice(&series.window(d).to_le_bytes());
                if let Some(m) = series.meta_of(d) {
                    key.push(m.t);
                    key.extend_from_slice(m.v);
                }
                if !open.contains_key(&key) {
                    *size += key.len() + 128;
                    open.insert(key.clone(), Default::default());
                }
                let Some((n, b)) = open.get_mut(&key) else { return Ok(false) };
                if *n > 0 && b.len() + d.len() > MOST_BYTES {
                    *size -= b.len();
                    ready += b.len();
                    full.push(std::mem::take(b));
                    *n = 0;
                }
                b.extend_from_slice(d);
                *size += d.len();
                *n += 1;
                if *n == MOST {
                    *size -= b.len();
                    ready += b.len();
                    full.push(std::mem::take(b));
                    *n = 0;
                }
                if *size > WAITING {
                    // the larger half; the others may still get more
                    let usual = *size / open.len();
                    for b in open.extract_if(|k, b| k.len() + 128 + b.1.len() >= usual).map(|x| x.1.1).filter(|b| !b.is_empty()) {
                        full.push(b);
                    }
                    *size = open.iter().map(|(k, b)| k.len() + 128 + b.1.len()).sum();
                    ready += WAITING;
                }
                Ok(ready < AHEAD)
            })?;
            if cu.done {
                // in the order of their time, as far as one knows
                let mut last: Vec<_> = open.drain().filter(|x| !x.1.1.is_empty()).collect();
                last.sort_unstable_by(|a, b| b.0.cmp(&a.0));
                full.extend(last.into_iter().map(|x| x.1.1));
                *size = 0;
            }
        }
        while out.len() < AHEAD
            && let Some(b) = full.pop()
        {
            let mut id = |first: &[u8]| (0..).map(|n| hash_bytes(n, first)).find(|h| ids.insert(*h)).unwrap_or(0);
            series.buckets(&b, c.rule, &mut id, out)?;
            env.run.tick(MOST as i64)?;
        }
        mem.set(*size + full.iter().map(Vec::len).sum::<usize>() + ids.len() * 16)?;
        Ok(if full.is_empty() && cu.done { Fed::End } else { Fed::More })
    }
    fn rest(&mut self) {
        self.cu.rest();
    }
}
