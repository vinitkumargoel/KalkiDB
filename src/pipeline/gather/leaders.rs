//! Which rows, or groups, may be among the first in the order of a value.
use crate::pipeline::gather::Rows;

/// A whole number for each double, in the same order: NaN comes before all numbers, and -0 is the same as 0.
pub fn order(x: f64) -> i64 {
    if x.is_nan() {
        return i64::MIN;
    }
    let b = (x + 0.0).to_bits() as i64;
    b ^ ((b >> 63) as u64 >> 1) as i64
}
/// Those that may be among the first `most`, in the order they came. `key` gives numbers in the order of the values. None: it is too many.
pub fn leaders<'r>(all: impl Iterator<Item = Rows<'r>> + Clone, down: bool, most: usize, key: impl Fn(usize) -> i64) -> Option<Vec<u32>> {
    const FEW: usize = if cfg!(feature = "tiny-segments") { 4 } else { 1024 };
    let limit = all.clone().map(|r| r.len()).sum::<usize>() / 8 + 4 * most + FEW;
    let mut room = 4 * most + FEW;
    // the greatest are wanted
    let key = |r: usize| if down { key(r) } else { !key(r) };
    let (mut l, mut least, mut keys): (Vec<(i64, u32)>, i64, Vec<i64>) = (Vec::with_capacity(room), i64::MIN, vec![]);
    let mut trim = |l: &mut Vec<(i64, u32)>, least: &mut i64| {
        if l.len() > most {
            keys.clear();
            keys.extend(l.iter().map(|x| x.0));
            *least = *keys.select_nth_unstable_by(most - 1, |a, b| b.cmp(a)).1;
            l.retain(|x| x.0 >= *least);
        }
        // so many are the same
        l.len() <= limit
    };
    for rows in all {
        for i in 0..rows.len() {
            let r = rows.at(i);
            let k = key(r);
            if k >= least {
                l.push((k, r as u32));
                if l.len() >= room {
                    if !trim(&mut l, &mut least) {
                        return None;
                    }
                    room = room.max(2 * l.len());
                }
            }
        }
    }
    trim(&mut l, &mut least).then(|| l.into_iter().map(|x| x.1).collect())
}
