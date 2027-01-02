//! News for streams that want documents with certain values in one field, such as the messages of one channel: which values the last
//! writes had, so that a write only wakes the streams it may be for.
use super::{At, Scope};
use crate::language::wish::{Has, Wish, has};
use crate::storage::oplog::{DELETE, INSERT, REPLACE, UPDATE};
use std::collections::HashMap;

/// Fields of one collection. Streams that ask for more of them hear of every write.
const FIELDS: usize = 16;
/// Values remembered of a field that nobody waits for now, about.
const KEYS: usize = 1000;

#[derive(Default)]
pub(super) struct Keys {
    /// By the collection's name.
    of: HashMap<String, Fields>,
}
struct Fields {
    /// Updates, whatever documents they are of.
    updates: Scope,
    fields: Vec<Field>,
}
struct Field {
    path: Vec<Box<[u8]>>,
    /// Writes of which only the filter itself can tell. As many wait for these as for the field.
    others: Scope,
    /// By the value's hash.
    keys: HashMap<u64, Scope>,
    /// The optime of the last write whose value was not in `keys`.
    gone: u64,
    /// So many values make it forget those that nobody waits for.
    most: usize,
}
/// Nothing is known but that something has happened until then.
fn since(ts: u64) -> Scope {
    Scope { lost: ts, ..Scope::default() }
}
impl Field {
    fn forget(&mut self) {
        for s in self.keys.values().filter(|s| s.waiting == 0) {
            self.gone = self.gone.max(s.last());
        }
        self.keys.retain(|_, s| s.waiting > 0);
        self.most = 2 * self.keys.len() + KEYS;
    }
}
impl Keys {
    fn field(&self, ns: &str, w: &Wish) -> Option<(&Fields, &Field)> {
        let f = self.of.get(ns)?;
        Some((f, f.fields.iter().find(|f| f.path == w.path())?))
    }
    /// Counts a command that waits. `last`: when the collection was last changed. False: there are too many fields.
    pub fn watch(&mut self, ns: &str, w: &Wish, last: u64) -> bool {
        let f = self.of.entry(ns.into()).or_insert_with(|| Fields { updates: since(last), fields: vec![] });
        let at = match f.fields.iter().position(|f| f.path == w.path()) {
            Some(i) => i,
            None => {
                if f.fields.len() >= FIELDS {
                    f.fields.retain(|f| f.others.waiting > 0);
                }
                if f.fields.len() >= FIELDS {
                    return false;
                }
                f.fields.push(Field { path: w.path().into(), others: since(last), keys: HashMap::new(), gone: last, most: KEYS });
                f.fields.len() - 1
            }
        };
        f.updates.waiting += w.updates as usize;
        let f = &mut f.fields[at];
        f.others.waiting += 1;
        if f.keys.len() >= f.most {
            f.forget();
        }
        let gone = f.gone;
        w.keys().iter().for_each(|k| f.keys.entry(*k).or_insert_with(|| since(gone)).waiting += 1);
        true
    }
    pub fn leave(&mut self, ns: &str, w: &Wish) {
        let f = self.of.get_mut(ns).unwrap();
        f.updates.waiting -= w.updates as usize;
        let f = f.fields.iter_mut().find(|f| f.path == w.path()).unwrap();
        f.others.waiting -= 1;
        w.keys().iter().for_each(|k| f.keys.get_mut(k).unwrap().waiting -= 1);
    }
    /// Notes a write. Does somebody wait for it?
    pub fn note(&mut self, ns: &str, (kind, doc): (u8, &[u8]), ts: u64, at: At, known: u64) -> bool {
        let Some(f) = self.of.get_mut(ns) else { return false };
        match kind {
            UPDATE => return f.updates.hear(ts, at, known),
            DELETE => return false, // its event has no document
            _ => {}
        }
        let mut due = false;
        for f in &mut f.fields {
            match if matches!(kind, INSERT | REPLACE) { has(doc, &f.path) } else { Has::Unknown } {
                Has::Unknown => due |= f.others.hear(ts, at, known),
                Has::Keys(v) => {
                    for k in v {
                        match f.keys.get_mut(&k) {
                            Some(s) => due |= s.hear(ts, at, known),
                            None => f.gone = ts,
                        }
                    }
                }
            }
        }
        due
    }
    /// Has something happened behind an optime that this may be about? None: it is not known here.
    pub fn told(&self, ns: &str, w: &Wish, seen: u64) -> Option<bool> {
        let (all, f) = self.field(ns, w)?;
        let key = |k| f.keys.get(k).map_or(f.gone, Scope::last) > seen;
        Some(f.others.last() > seen || w.updates && all.updates.last() > seen || w.keys().iter().any(key))
    }
    /// Where the first such change is; Some(None) if there was none. None: it is not known.
    pub fn first(&self, ns: &str, w: &Wish, seen: u64) -> Option<Option<At>> {
        let (all, f) = self.field(ns, w)?;
        if f.gone > seen && w.keys().iter().any(|k| !f.keys.contains_key(k)) {
            return None;
        }
        let mut first = None;
        for s in w.keys().iter().filter_map(|k| f.keys.get(k)).chain([&f.others]).chain(w.updates.then_some(&all.updates)) {
            if s.lost > seen {
                return None;
            }
            first = first.into_iter().chain(s.first(seen)).min();
        }
        Some(first)
    }
    /// Forgets the collections and fields that nobody waits for.
    pub fn forget(&mut self) {
        for f in self.of.values_mut() {
            f.fields.retain(|f| f.others.waiting > 0);
            f.fields.iter_mut().for_each(Field::forget);
        }
        self.of.retain(|_, f| !f.fields.is_empty());
    }
}
