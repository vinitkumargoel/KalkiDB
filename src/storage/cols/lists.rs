//! Columns for the fields of what is in lists: which places of them belong to which document.
use crate::language::query::Path;
use crate::types::bson::*;
use super::{STEP, WORD};
use super::column::{Column, Got, fetch};

/// Where the items of a list are in the columns of its fields. They lie one after another as the documents do, until a list grows:
/// then it gets new places at the end.
pub(super) struct List {
    pub(super) path: Path,
    pub(super) rows: usize,
    first: Vec<u32>,
    len: Vec<u16>,
    /// How many places were given away, and how many of them are in use.
    next: usize,
    pub(super) live: usize,
    /// Rows of which only the document can tell, for something in the list is no document, or there is an array on the way to it.
    pub(super) odd: usize,
    /// No list has moved, so that the places of a row follow those of the row before it.
    neat: bool,
    /// Rows that have changed since. They are looked at when a query wants the list, so that other queries need not wait for that, and
    /// a row that changes again and again is looked at once. `bits`: is a row in it?
    pub(super) late: Vec<u32>,
    pub(super) bits: Vec<u64>,
}
/// The length of such a list.
const UNKNOWN: u16 = u16::MAX;
/// The items that $unwind makes of what a document has at a path. None: some are no documents, or it is hard to tell.
fn items<'a>(doc: &'a [u8], segs: &[Box<[u8]>], out: &mut Vec<&'a [u8]>) -> bool {
    out.clear();
    match fetch(doc, segs) {
        Got::Here(e) if e.t == ARRAY => {
            for x in iter(e.v) {
                if x.t != DOC || out.len() + 1 == UNKNOWN as usize {
                    return false;
                }
                out.push(x.v);
            }
        }
        Got::Here(e) if e.t == DOC => out.push(e.v),
        Got::Here(e) if e.t == MISSING || e.is_nullish() => {}
        _ => return false,
    }
    true
}
impl List {
    pub(super) fn new(path: &str) -> List {
        List { path: Path::new(path), rows: 0, first: vec![], len: vec![], next: 0, live: 0, odd: 0, neat: true, late: vec![], bits: vec![] }
    }
    pub(super) fn at(&self, i: usize) -> std::ops::Range<usize> {
        let n = if self.len[i] == UNKNOWN { 0 } else { self.len[i] as usize };
        self.first[i] as usize..self.first[i] as usize + n
    }
    pub(super) fn places(&self) -> usize {
        self.next
    }
    /// Notes how many items a row has, None if that can't be told, and gives the places it had.
    fn put(&mut self, i: usize, n: Option<usize>) -> std::ops::Range<usize> {
        let new = i == self.rows;
        if new {
            self.first.push(self.next as u32);
            self.len.push(0);
            self.rows += 1;
        }
        let had = self.at(i);
        self.odd -= (self.len[i] == UNKNOWN) as usize;
        self.odd += n.is_none() as usize;
        let len = n.unwrap_or(0);
        if len > had.len() {
            self.neat &= new;
            self.first[i] = self.next as u32;
            self.next += len;
        } else {
            self.neat &= len == had.len();
        }
        self.live = self.live + len - had.len();
        self.len[i] = n.map_or(UNKNOWN, |n| n as u16);
        had
    }
    /// The places of all items that so many rows from one on have, if they lie side by side.
    pub(super) fn span(&self, from: usize, n: usize) -> Option<std::ops::Range<usize>> {
        (self.neat && n > 0).then(|| self.first[from] as usize..self.at(from + n - 1).end)
    }
    /// Have the lists that moved left too many places behind?
    pub(super) fn sparse(&self) -> bool {
        self.next > self.live + self.live / 2 + STEP
    }
    /// Gives all of them new places, one after another again, and says which had been these.
    pub(super) fn pack(&mut self) -> Vec<u32> {
        let was: Vec<_> = (0..self.rows).map(|i| self.at(i)).collect();
        self.next = 0;
        for (first, w) in self.first.iter_mut().zip(&was) {
            *first = self.next as u32;
            self.next += w.len();
        }
        self.neat = true;
        was.into_iter().flat_map(|w| w.start as u32..w.end as u32).collect()
    }
    /// About how many places it needs for so many rows.
    pub(super) fn guess(&self, all: usize) -> usize {
        if self.rows < STEP.min(all) { all.saturating_mul(4) } else { (self.next as u128 * all as u128 / self.rows.max(1) as u128) as usize / 32 * 33 + WORD }
    }
    pub(super) fn size(&self) -> usize {
        (self.first.capacity() + self.late.capacity()) * 4 + self.len.capacity() * 2 + self.bits.capacity() * 8
    }
    pub(super) fn is_in(&self, paths: &[&str]) -> bool {
        paths.iter().any(|p| p.split_once('\0').is_some_and(|p| p.0 == self.path.s))
    }
    pub(super) fn later(&mut self, i: usize) {
        if self.bits.len() <= i / 64 {
            self.bits.resize(self.rows.div_ceil(64), 0);
        }
        if self.bits[i / 64] >> (i % 64) & 1 == 0 {
            self.bits[i / 64] |= 1 << (i % 64);
            self.late.push(i as u32);
        }
    }
    /// What $unwind makes of a document, None if that can't be told. `list` has it, or nothing.
    fn look<'a>(&self, doc: Option<&'a [u8]>, list: &mut Vec<&'a [u8]>) -> Option<usize> {
        let known = doc.is_none_or(|d| items(d, &self.path.segs, list));
        if doc.is_none() || !known {
            list.clear();
        }
        known.then_some(list.len())
    }
    /// The next document for these columns, which may be new to the list, too.
    pub(super) fn read<'a>(&mut self, i: usize, doc: Option<&'a [u8]>, cols: &mut [&mut Column], all: usize, list: &mut Vec<&'a [u8]>) {
        let n = self.look(doc, list);
        if self.rows == i {
            self.put(i, n);
        }
        put_items(self, i, 0..0, list, cols, all);
        cols.iter_mut().for_each(|c| c.rows += 1);
    }
    /// A document has changed, and so may its list have.
    pub(super) fn anew<'a>(&mut self, i: usize, doc: Option<&'a [u8]>, cols: &mut [Column], all: usize, list: &mut Vec<&'a [u8]>) {
        let n = self.look(doc, list);
        let had = self.put(i, n);
        let mut of: Vec<_> = cols.iter_mut().filter(|c| i < c.rows && c.list() == Some(&self.path.s)).collect();
        put_items(self, i, had, list, &mut of, all);
    }
}
/// Puts what the items of a row have into the columns of their fields.
fn put_items(l: &List, i: usize, had: std::ops::Range<usize>, items: &[&[u8]], cols: &mut [&mut Column], all: usize) {
    let to = l.at(i);
    for c in cols {
        let end = c.slots;
        for k in had.clone().filter(|k| !to.contains(k) && *k < end) {
            c.take(k, None);
        }
        if to.is_empty() {
            continue;
        }
        // (the first few tell how many there will be)
        c.room(to.end, if l.rows < STEP { to.end * 2 } else { l.guess(all) });
        for (k, d) in to.clone().zip(items) {
            c.put(k, Some(d));
            c.slots = c.slots.max(k + 1);
        }
    }
}
/// The name of a column for a field that the items of a list have. `path` is that after an $unwind. None: it is not in the items.
pub fn in_list(list: &str, path: &str) -> Option<String> {
    path.strip_prefix(list)?.strip_prefix('.').map(|of| format!("{list}\0{of}"))
}
