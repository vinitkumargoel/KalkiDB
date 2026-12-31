//! Cutting a frame into shards, and getting it back from any d of them. The mathematics is not ours: it is the crate `reed-solomon-erasure`, with the
//! field and the matrix that MinIO, Backblaze and others use too, so what is on the drives does not depend on a version of it.
use reed_solomon_erasure::galois_8::ReedSolomon;
use std::io;

pub(super) struct Code {
    /// Shards of a frame that are its bytes as they are, and spare ones.
    pub(super) d: usize,
    pub(super) p: usize,
    rs: ReedSolomon,
}
impl Code {
    pub(super) fn new(d: usize, p: usize) -> io::Result<Code> {
        let rs = ReedSolomon::new(d, p).map_err(|e| io::Error::other(format!("{d} and {p} drives are no way to spread files: {e}")))?;
        Ok(Code { d, p, rs })
    }
    /// Bytes of each shard of a frame of so many.
    pub(super) fn shard(&self, len: usize) -> usize {
        len.div_ceil(self.d).next_multiple_of(8)
    }
    /// All shards of a frame, each behind `room` zeros.
    pub(super) fn cut(&self, b: &[u8], room: usize) -> io::Result<Vec<Vec<u8>>> {
        let n = self.shard(b.len());
        let mut all: Vec<Vec<u8>> = (0..self.d + self.p)
            .map(|i| {
                let mut s = Vec::with_capacity(room + n);
                s.resize(room, 0);
                if i < self.d {
                    s.extend_from_slice(&b[(i * n).min(b.len())..((i + 1) * n).min(b.len())]);
                }
                s.resize(room + n, 0);
                s
            })
            .collect();
        let (data, spare) = all.split_at_mut(self.d);
        let data: Vec<&[u8]> = data.iter().map(|s| &s[room..]).collect();
        let mut spare: Vec<&mut [u8]> = spare.iter_mut().map(|s| &mut s[room..]).collect();
        self.rs.encode_sep(&data, &mut spare).map_err(wrong)?;
        Ok(all)
    }
    /// Works out those that are missing: all of them, or those with data alone. At least d must be there.
    pub(super) fn complete(&self, shards: &mut [Option<Vec<u8>>], all: bool) -> io::Result<()> {
        if all { self.rs.reconstruct(shards) } else { self.rs.reconstruct_data(shards) }.map_err(wrong)
    }
}
fn wrong(e: reed_solomon_erasure::Error) -> io::Error {
    io::Error::other(format!("the pieces of a file could not be put together: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn any_of_them_will_do() {
        for (d, p) in [(1, 1), (1, 2), (2, 1), (2, 2), (4, 2), (3, 5), (12, 4)] {
            let c = Code::new(d, p).unwrap();
            for len in [1, 7, 64, 1000, 70_001] {
                let b: Vec<u8> = (0..len).map(|i| (i * 31 + i / 253) as u8).collect();
                let all = c.cut(&b, 0).unwrap();
                assert!(all.len() == d + p && all.iter().all(|s| s.len() == c.shard(len)));
                assert_eq!(all[..d].concat()[..len], b);
                // every choice of p that are gone
                for gone in (0u32..1 << (d + p)).filter(|g| g.count_ones() as usize == p).step_by(if d > 4 { 37 } else { 1 }) {
                    let mut some: Vec<Option<Vec<u8>>> = all.iter().enumerate().map(|(i, s)| (gone >> i & 1 == 0).then(|| s.clone())).collect();
                    c.complete(&mut some, true).unwrap();
                    assert!(some.into_iter().map(Option::unwrap).eq(all.iter().cloned()));
                }
            }
        }
    }
    /// What is written today must be read by every later version.
    #[test]
    fn stays_as_it_is() {
        let c = Code::new(4, 2).unwrap();
        let all = c.cut(b"KalkiDB keeps files on many drives.", 0).unwrap();
        assert_eq!(all[4..], [[203, 207, 246, 155, 74, 190, 31, 63, 212, 226, 107, 195, 205, 86, 155, 107], [125, 228, 79, 119, 88, 104, 44, 193, 226, 211, 63, 110, 168, 245, 182, 54]].map(|x| x.to_vec()));
    }
}
