//! The file that keeps the dashboard's past through a restart: points are added to it as they are made, and it is written
//! anew when more of it is old than not.
use crate::base::sys;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

const FILE: &str = "dashboard-metrics";
const HEAD: &[u8; 4] = b"KDBM";

/// A point: seconds since 1970, and the values.
pub type Point<const N: usize> = (u32, [f32; N]);

pub struct History<const N: usize> {
    path: PathBuf,
    file: Option<File>,
    /// Points in the file.
    pub points: usize,
}
fn record<const N: usize>(tier: usize, p: &Point<N>, o: &mut Vec<u8>) {
    o.push(tier as u8);
    o.extend(p.0.to_le_bytes());
    p.1.iter().for_each(|x| o.extend(x.to_le_bytes()));
}
impl<const N: usize> History<N> {
    pub fn new(dir: &Path) -> Self {
        History { path: dir.join(FILE), file: None, points: 0 }
    }
    /// The points that were kept, each with its tier, the oldest first within one. Half of one at the end is left out.
    pub fn read(&self) -> Vec<(usize, Point<N>)> {
        let Ok(d) = std::fs::read(&self.path) else { return vec![] };
        let Some(d) = d.strip_prefix(HEAD).and_then(|d| d.strip_prefix(&[N as u8])) else { return vec![] };
        let word = |b: &[u8]| [b[0], b[1], b[2], b[3]];
        d.chunks_exact(5 + 4 * N).map(|r| (r[0] as usize, (u32::from_le_bytes(word(&r[1..])), std::array::from_fn(|i| f32::from_le_bytes(word(&r[5 + 4 * i..])))))).collect()
    }
    /// Writes all anew. What fails is tried again with the next one: the past is no reason to trouble the server.
    pub fn rewrite<'a>(&mut self, all: impl Iterator<Item = (usize, &'a Point<N>)>) {
        let mut o = HEAD.to_vec();
        o.push(N as u8);
        self.points = 0;
        for (tier, p) in all {
            record(tier, p, &mut o);
            self.points += 1;
        }
        let new = self.path.with_extension("tmp");
        let written = sys::private_to_write(&new).and_then(|mut f| f.write_all(&o)).and_then(|()| {
            self.file = None;
            std::fs::rename(&new, &self.path)
        });
        self.file = written.ok().and_then(|()| sys::private_to_append(&self.path).ok());
    }
    pub fn add(&mut self, tier: usize, p: &Point<N>) {
        let mut o = vec![];
        record(tier, p, &mut o);
        self.points += 1;
        if let Some(f) = &mut self.file
            && f.write_all(&o).is_err()
        {
            self.file = None; // (half a point would shift all that follow: it is written anew before long)
        }
    }
    pub fn lost(&self) -> bool {
        self.file.is_none()
    }
}
