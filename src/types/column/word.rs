//! Words of 64 bits with as many small numbers as fit. The lowest 4 bits tell how many there are; what is all ones stands for no value.

/// How the numbers of a word lie in it.
struct Way {
    /// The lowest 4 bits of the word, and the next 4 for those that have them.
    tag: u8,
    more: u8,
    /// Bits of each number, without the zeros it ends in.
    bits: u32,
    /// Bits that tell how many of those there are, and what each counts for.
    zeros: u32,
    unit: u32,
    many: usize,
}
const fn way(tag: u8, more: u8, bits: u32, zeros: u32, unit: u32, many: usize) -> Way {
    Way { tag, more, bits, zeros, unit, many }
}
/// Those that hold most come first.
const WAYS: [Way; 36] = [
    way(1, 0, 1, 0, 0, 60),
    way(2, 0, 2, 0, 0, 30),
    way(3, 0, 3, 0, 0, 20),
    way(4, 0, 4, 0, 0, 15),
    way(5, 0, 5, 0, 0, 12),
    way(6, 0, 6, 0, 0, 10),
    way(7, 1, 2, 4, 1, 9),
    way(7, 0, 7, 0, 0, 8),
    way(7, 2, 3, 4, 1, 8),
    way(8, 0, 8, 0, 0, 7),
    way(7, 3, 4, 4, 1, 7),
    way(8, 1, 4, 4, 4, 7),
    way(9, 0, 10, 0, 0, 6),
    way(7, 4, 5, 4, 1, 6),
    way(8, 2, 5, 4, 4, 6),
    way(8, 8, 4, 5, 4, 6),
    way(10, 0, 12, 0, 0, 5),
    way(7, 5, 7, 4, 1, 5),
    way(8, 3, 7, 4, 4, 5),
    way(8, 9, 6, 5, 4, 5),
    way(11, 0, 15, 0, 0, 4),
    way(7, 6, 10, 4, 1, 4),
    way(8, 4, 10, 4, 4, 4),
    way(8, 10, 9, 5, 4, 4),
    way(12, 0, 20, 0, 0, 3),
    way(7, 7, 14, 4, 1, 3),
    way(8, 5, 14, 4, 4, 3),
    way(8, 11, 13, 5, 4, 3),
    way(13, 0, 30, 0, 0, 2),
    way(7, 8, 24, 4, 1, 2),
    way(8, 6, 24, 4, 4, 2),
    way(8, 12, 23, 5, 4, 2),
    way(14, 0, 60, 0, 0, 1),
    way(7, 9, 52, 4, 1, 1),
    way(8, 7, 52, 4, 4, 1),
    way(8, 13, 51, 5, 4, 1),
];
/// This many times the last number of the word before, times what the next 4 bits say and one more.
const AGAIN: u64 = 15;
const RUN: usize = 120;

impl Way {
    /// The bits of a number, if it fits.
    fn put(&self, n: Option<u128>) -> Option<u64> {
        let none = (1u64 << (self.bits + self.zeros)) - 1;
        let Some(n) = n else { return Some(none) };
        let skip = if self.zeros == 0 || n == 0 { 0 } else { (n.trailing_zeros() / self.unit).min((1 << self.zeros) - 1) };
        let rest = n >> (skip * self.unit.max(1));
        if rest >> self.bits != 0 {
            return None;
        }
        let all = (rest as u64) << self.zeros | skip as u64;
        (all != none).then_some(all)
    }
    fn get(&self, all: u64) -> Option<u128> {
        if all == (1u64 << (self.bits + self.zeros)) - 1 {
            return None;
        }
        let skip = all & ((1 << self.zeros) - 1);
        Some(((all >> self.zeros) as u128) << (skip as u32 * self.unit))
    }
}
/// Is there a word that holds this number?
pub fn fits(n: u128) -> bool {
    WAYS[32..].iter().any(|w| w.put(Some(n)).is_some())
}
/// Makes words of numbers that all fit. `fresh`: a value as it is comes right before them, which counts as a zero.
pub fn pack(mut all: &[Option<u128>], fresh: bool, mut f: impl FnMut(u64)) {
    let mut last = fresh.then_some(Some(0));
    while !all.is_empty() {
        let same = all.iter().take(16 * RUN).take_while(|n| last == Some(**n)).count() / RUN;
        if same > 0 {
            f((same as u64 - 1) << 4 | AGAIN);
            all = &all[same * RUN..];
            continue;
        }
        let try_one = |w: &Way| {
            let from = if matches!(w.tag, 7 | 8) { 8 } else { 4 };
            let start = w.tag as u64 | if from == 8 { (w.more as u64) << 4 } else { 0 };
            let each = all.get(..w.many)?.iter().enumerate();
            let word = each.into_iter().try_fold(start, |word, (i, n)| Some(word | w.put(*n)? << (from + i as u32 * (w.bits + w.zeros))))?;
            Some((word, w.many))
        };
        let Some((word, n)) = WAYS.iter().find_map(try_one) else { return debug_assert!(false, "a number that fits nowhere") };
        f(word);
        last = Some(all[n - 1]);
        all = &all[n..];
    }
}
/// The numbers of a word go to `out`. Tells how many times each is there: more than once only for a word that repeats `last`.
pub fn unpack(word: u64, last: Option<u128>, out: &mut Vec<Option<u128>>) -> Option<usize> {
    let (tag, more) = ((word & 15) as u8, (word >> 4 & 15) as u8);
    if word & 15 == AGAIN {
        out.push(last);
        return Some((more as usize + 1) * RUN);
    }
    let from = if matches!(tag, 7 | 8) { 8 } else { 4 };
    let w = WAYS.iter().find(|w| w.tag == tag && (from == 4 || w.more == more))?;
    let size = w.bits + w.zeros;
    out.extend((0..w.many as u32).map(|i| w.get(word >> (from + i * size) & ((1 << size) - 1))));
    Some(1)
}
