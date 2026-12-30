mod clean;
mod mend;
mod open;
mod packing;

use super::volume::PIECE;
use super::*;
use std::io::Read;

pub(super) struct Dir(pub(super) PathBuf);
impl Dir {
    pub(super) fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("kalkidb-blobs-{name}-{}", std::process::id()));
        _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.0);
    }
}
pub(super) fn put(b: &Arc<Blobs>, content: &[u8]) -> Id {
    let mut w = b.begin();
    content.chunks(7001).for_each(|c| w.add(c).unwrap());
    let (id, n) = w.finish().unwrap();
    assert_eq!(n, content.len() as u64);
    id
}
pub(super) fn all(b: &Arc<Blobs>, id: &Id) -> Vec<u8> {
    part(b, id, 0, b.len(id).unwrap())
}
fn part(b: &Arc<Blobs>, id: &Id, from: u64, to: u64) -> Vec<u8> {
    let mut o = vec![];
    b.read(id, from, to).unwrap().read_to_end(&mut o).unwrap();
    o
}
#[test]
fn comes_back() {
    let d = Dir::new("back");
    let b = Blobs::open(&d.0).unwrap();
    let content = |n: usize| (0..n).map(|i| (i * 31 + i / 251) as u8).collect::<Vec<u8>>();
    let sizes = [0, 1, 7, 8, PIECE - 1, PIECE, PIECE + 1, 3 * PIECE + 5];
    let ids: Vec<Id> = sizes.iter().map(|&n| put(&b, &content(n))).collect();
    let mut lost = b.begin();
    lost.add(&content(2 * PIECE)).unwrap();
    drop(lost);
    for b in [b, Blobs::open(&d.0).unwrap()] {
        for (id, &n) in ids.iter().zip(&sizes) {
            assert_eq!(all(&b, id), content(n));
        }
        let (id, whole) = (&ids[7], content(sizes[7]));
        for (from, to) in [(0, 0), (5, 9), (PIECE - 1, PIECE + 1), (PIECE, 2 * PIECE), (whole.len() - 1, whole.len())] {
            assert_eq!(part(&b, id, from as u64, to as u64), whole[from..to]);
        }
        assert!(b.read(id, 0, whole.len() as u64 + 1).is_none());
        assert_eq!(b.usage().blobs, 8);
    }
}
#[test]
fn goes_on_after_a_torn_write() {
    let d = Dir::new("torn");
    let b = Blobs::open(&d.0).unwrap();
    let one = put(&b, b"one");
    let path = b.volumes().unwrap()[0].path.clone();
    drop(b);
    std::io::Write::write_all(&mut std::fs::File::options().append(true).open(&path).unwrap(), &[7; 100]).unwrap();
    let b = Blobs::open(&d.0).unwrap();
    let two = put(&b, b"two");
    drop(b);
    let b = Blobs::open(&d.0).unwrap();
    assert_eq!((all(&b, &one), all(&b, &two)), (b"one".to_vec(), b"two".to_vec()));
}
#[test]
fn nobody_else_is_forgotten() {
    let d = Dir::new("keep");
    let b = Blobs::open(&d.0).unwrap();
    let (one, two) = (put(&b, b"one"), put(&b, b"two"));
    let mut open = b.begin();
    open.add(b"x").unwrap();
    assert_eq!(b.keep(&|id| *id == one, 1).dropped, 0);
    assert_eq!(b.keep(&|id| *id == one, u32::MAX).dropped, 1);
    let three = open.finish().unwrap().0;
    assert!(b.len(&two).is_none() && all(&b, &one) == b"one" && all(&b, &three) == b"x");
}
#[test]
fn a_backup_shares_only_what_stays_as_it_is() {
    let d = Dir::new("shared");
    let one = put(&Blobs::open(&d.0).unwrap(), b"one");
    // after a start nobody knows yet whether the newest volume is gone on with
    let b = Blobs::open(&d.0).unwrap();
    assert!(!b.volumes().unwrap()[0].full);
    drop(b);
    let (_, path) = volumes_in(&d.0).unwrap().remove(0);
    let (link, before) = (d.0.join("link"), std::fs::read(&path).unwrap());
    std::fs::hard_link(&path, &link).unwrap();
    let b = Blobs::open(&d.0).unwrap();
    let two = put(&b, b"two");
    assert_eq!(std::fs::read(&link).unwrap(), before);
    let full: Vec<bool> = b.volumes().unwrap().iter().map(|v| v.full).collect();
    assert_eq!((full, all(&b, &one), all(&b, &two)), (vec![true, false], b"one".to_vec(), b"two".to_vec()));
}
