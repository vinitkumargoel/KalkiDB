//! Damaged blobs, what readers and checks say of them, and how they get whole again.
use super::super::volume::{HEAD, PIECE};
use super::*;
use crate::base::sys::FileExt;

fn content(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 13 + i / 253) as u8).collect()
}
/// Damages a piece of a blob: its content, or its head.
fn hit(b: &Blobs, id: &Id, n: usize, head: bool) {
    let (path, off) = b.known(|k| {
        let s = k.blobs[id].spots[n];
        (k.volumes[&{ s.vol }].path.clone(), s.off as u64)
    });
    let at = if head { off + 9 } else { off + HEAD as u64 + 3 };
    std::fs::File::options().write(true).open(path).unwrap().write_all_at(&[0xEE; 5], at).unwrap();
}
fn fails(b: &Arc<Blobs>, id: &Id) -> bool {
    b.read(id, 0, b.len(id).unwrap()).unwrap().read_to_end(&mut vec![]).is_err()
}
#[test]
fn a_copy_is_whole_or_not_there() {
    let d = Dir::new("copy");
    let b = Blobs::open(&d.0).unwrap();
    for n in [1, PIECE, 9 * PIECE + 77] {
        let id = put(&b, &content(n));
        let (copy, len) = b.copy(&id).unwrap().unwrap();
        assert!(copy != id && len == n as u64 && all(&b, &copy) == content(n));
        // (each goes by itself)
        b.remove(&[id]);
        assert!(b.copy(&id).unwrap().is_none());
        assert!(all(&Blobs::open(&d.0).unwrap(), &copy) == content(n));
    }
    let id = put(&b, &content(9 * PIECE));
    let (blobs, open) = (b.count(), b.known(|k| k.counted().1));
    for n in [8, 4, 0] {
        hit(&b, &id, n, n == 4);
        assert!(b.copy(&id).unwrap().is_none());
        assert_eq!((b.count(), b.known(|k| k.counted().1)), (blobs, open));
    }
}
#[test]
fn only_damaged_pieces_are_fetched() {
    let d = Dir::new("mend");
    let b = Blobs::open(&d.0).unwrap();
    let whole = content(5 * PIECE + 77);
    let (id, other) = (put(&b, &whole), put(&b, b"other"));
    for (n, head) in [(1, false), (3, true), (5, false)] {
        hit(&b, &id, n, head);
    }
    let before = b.usage();
    // whoever meets it says so, once
    assert_eq!(before.damaged, 0);
    assert!(fails(&b, &id) && fails(&b, &id));
    assert_eq!((b.usage().damaged, b.hurt()[0].id, b.hurt()[0].owner.clone()), (1, id, Owner::Unknown));
    // nobody has it, or only a part, or something else
    assert_eq!(b.mend(&id, false, &mut |_, _| None).unwrap(), Mended::Hurt);
    let mut asked = vec![];
    let r = b.mend(&id, true, &mut |from, to| {
        asked.push((from, to));
        let mut p = whole[from as usize..to as usize].to_vec();
        p[0] ^= (from == PIECE as u64) as u8;
        Some(p)
    });
    let p = PIECE as u64;
    assert_eq!((r.unwrap(), asked), (Mended::Hurt, vec![(p, 2 * p), (3 * p, 4 * p), (5 * p, 5 * p + 77)]));
    assert_eq!(b.usage().damaged, 1);
    let mut reader = b.read(&id, 0, whole.len() as u64).unwrap();
    let mut asked = 0;
    let r = b.mend(&id, false, &mut |from, to| {
        asked += 1;
        Some(whole[from as usize..to as usize].to_vec())
    });
    assert_eq!((r.unwrap(), asked), (Mended::Whole, 1));
    // (one who began before still has the old place, and that is no news)
    assert!(reader.read_to_end(&mut vec![]).is_err());
    let now = b.usage();
    assert_eq!((now.damaged, now.blobs, now.live), (0, before.blobs, before.live));
    assert!(now.dead > before.dead);
    for b in [b, Blobs::open(&d.0).unwrap()] {
        assert!(all(&b, &id) == whole && all(&b, &other) == b"other");
    }
}
#[test]
fn nobodys_damage_does_not_count() {
    let d = Dir::new("nobody");
    let b = Blobs::open(&d.0).unwrap();
    let id = put(&b, &content(100));
    hit(&b, &id, 0, false);
    b.check_some(u64::MAX).unwrap();
    assert_eq!(b.usage().damaged, 1);
    b.owned(&id, Owner::Nobody);
    b.check_some(u64::MAX).unwrap();
    assert_eq!((b.usage().damaged, b.hurt().len()), (0, 0));
    // its card has come after all, or somebody reads it
    b.look_again();
    assert_eq!(b.usage().damaged, 1);
    b.owned(&id, Owner::Nobody);
    assert!(fails(&b, &id));
    assert_eq!(b.usage().damaged, 1);
    b.remove(&[id]);
    assert_eq!((b.usage().damaged, b.mend(&id, true, &mut |_, _| None).unwrap()), (0, Mended::Gone));
}
#[test]
fn a_blob_that_goes_meanwhile_does_not_come_back() {
    let d = Dir::new("meanwhile");
    let b = Blobs::open(&d.0).unwrap();
    let whole = content(3 * PIECE);
    let id = put(&b, &whole);
    hit(&b, &id, 1, false);
    let r = b.mend(&id, true, &mut |from, to| {
        b.remove(&[id]);
        Some(whole[from as usize..to as usize].to_vec())
    });
    assert_eq!((r.unwrap(), b.len(&id), b.usage().live), (Mended::Gone, None, 0));
}
