//! Compressed pieces beside others: read, listed, moved, mended, and copied for a backup.
use super::super::volume::{FORMAT, HEAD, PIECE, PLAIN, SIZE};
use super::*;
use crate::base::sys::FileExt;

/// Lines that repeat a lot, but not each other.
fn text(seed: u64, n: usize) -> Vec<u8> {
    let mut o = Vec::with_capacity(n + 80);
    for i in 0.. {
        if o.len() >= n {
            break;
        }
        o.extend_from_slice(format!("{{\"order\": {}, \"state\": \"paid\", \"total\": {}}}\n", seed * 1_000_000 + i, i * i % 9973).as_bytes());
    }
    o.truncate(n);
    o
}
fn noise(n: usize) -> Vec<u8> {
    (0..n / 8 + 1).flat_map(|_| crate::types::bson::random_bytes::<8>()).take(n).collect()
}
fn tidy(b: &Blobs) {
    while b.tidy().unwrap() {}
}
fn formats(b: &Blobs) -> Vec<u8> {
    let mut all: Vec<(u64, u8)> = b.known(|k| k.volumes.values().map(|v| (v.id, v.format)).collect());
    all.sort();
    all.into_iter().map(|v| v.1).collect()
}
#[test]
fn compressed_files_come_back() {
    let d = Dir::new("packed");
    let b = Blobs::open(&d.0).unwrap();
    b.compress();
    let mixed = [text(1, PIECE), noise(PIECE), text(2, 5000)].concat();
    // (two volumes, so that one has a list)
    let all_of = [vec![], b"short".to_vec(), text(3, 200), text(4, PIECE), text(5, PIECE + 1), noise(3 * PIECE + 9), mixed, text(6, 7 * PIECE + 77), noise(SIZE as usize), text(7, 9000)];
    let ids: Vec<Id> = all_of.iter().map(|c| put(&b, c)).collect();
    b.known(|k| {
        let s = &k.blobs[&ids[6]].spots;
        assert!((s[0].stored as usize) < PIECE / 2 && s[1].stored as usize == PIECE && s[2].stored < 2500);
    });
    let again = Blobs::open(&d.0).unwrap();
    assert_eq!(again.known(|k| k.recount()), b.known(|k| k.recount()));
    assert!(formats(&b).iter().all(|f| *f == FORMAT) && formats(&b).len() > 1);
    for b in [b, again] {
        for (id, c) in ids.iter().zip(&all_of) {
            assert!(all(&b, id) == *c && b.len(id) == Some(c.len() as u64));
        }
        let (id, c) = (&ids[7], &all_of[7]);
        for (from, to) in [(0, 1), (PIECE - 1, PIECE + 1), (3 * PIECE + 5, 3 * PIECE + 6), (c.len() - 1, c.len())] {
            assert_eq!(part(&b, id, from as u64, to as u64), c[from..to]);
        }
        b.check_some(u64::MAX).unwrap();
        assert_eq!(b.usage().damaged, 0);
    }
}
#[test]
fn old_files_are_compressed_later() {
    let d = Dir::new("later");
    let b = Blobs::open(&d.0).unwrap();
    let mut files: Vec<(Id, Vec<u8>)> = (0..2 * SIZE / PIECE as u64 + 3).map(|i| text(i, PIECE + i as usize)).map(|c| (put(&b, &c), c)).collect();
    tidy(&b);
    assert!(formats(&b).iter().all(|f| *f == PLAIN) && b.usage().used > 2 * SIZE);
    drop(b);
    let b = Blobs::open(&d.0).unwrap();
    b.compress();
    let mut slow = b.read(&files[0].0, 0, files[0].1.len() as u64).unwrap();
    tidy(&b);
    // none is left of the old format, not even the newest one
    assert!(formats(&b).iter().all(|f| *f == FORMAT));
    let u = b.usage();
    assert!(u.used < u.live / 2 && u.live == files.iter().map(|f| f.1.len() as u64).sum::<u64>(), "{u:?}");
    let mut o = vec![];
    if cfg!(unix) {
        slow.read_to_end(&mut o).unwrap();
        assert!(o == files[0].1);
    }
    // without the option new ones are stored as they are, and those that are compressed stay that and can be moved
    drop((slow, b));
    let b = Blobs::open(&d.0).unwrap();
    let c = text(99, PIECE);
    files.push((put(&b, &c), c));
    let gone: Vec<Id> = files.iter().step_by(2).map(|f| f.0).collect();
    b.remove(&gone);
    let mut t = b.tail.lock().unwrap();
    b.close(&mut t).unwrap();
    drop(t);
    tidy(&b);
    for b in [&b, &Blobs::open(&d.0).unwrap()] {
        assert!(files.iter().skip(1).step_by(2).all(|(id, c)| all(b, id) == *c));
        assert!(gone.iter().all(|id| b.len(id).is_none()) || b.count() > 0);
    }
    assert!(b.usage().used < SIZE);
}
#[test]
fn pictures_stay_where_they_are() {
    let d = Dir::new("pictures");
    let b = Blobs::open(&d.0).unwrap();
    let c = noise(PIECE * 3);
    let id = put(&b, &c);
    drop(b);
    let b = Blobs::open(&d.0).unwrap();
    b.compress();
    let before = b.known(|k| k.blobs[&id].spots.to_vec());
    tidy(&b);
    assert_eq!((b.known(|k| k.blobs[&id].spots.to_vec()), formats(&b)), (before, vec![PLAIN]));
    // the first one that is compressed begins a new volume
    let t = text(1, PIECE);
    let two = put(&b, &t);
    assert_eq!(formats(&b), vec![PLAIN, FORMAT]);
    let b = Blobs::open(&d.0).unwrap();
    assert!(all(&b, &id) == c && all(&b, &two) == t);
}
#[test]
fn a_damaged_one_is_mended() {
    let d = Dir::new("mendpacked");
    let b = Blobs::open(&d.0).unwrap();
    b.compress();
    let whole = text(1, 4 * PIECE + 77);
    let id = put(&b, &whole);
    // what was compressed, the checksum before it, and the head
    for (n, at) in [(0, HEAD + 40), (1, HEAD + 2), (2, 9)] {
        let (path, off) = b.known(|k| (k.volumes[&{ k.blobs[&id].spots[n].vol }].path.clone(), k.blobs[&id].spots[n].off as u64));
        std::fs::File::options().write(true).open(path).unwrap().write_all_at(&[0xEE; 5], off + at as u64).unwrap();
    }
    assert!(b.read(&id, 0, whole.len() as u64).unwrap().read_to_end(&mut vec![]).is_err() && b.usage().damaged == 1);
    let wrong = b.mend(&id, false, &mut |from, to| Some(text(2, (to - from) as usize))).unwrap();
    assert_eq!(wrong, Mended::Hurt);
    let mut asked = 0;
    let r = b.mend(&id, true, &mut |from, to| {
        asked += 1;
        Some(whole[from as usize..to as usize].to_vec())
    });
    assert_eq!((r.unwrap(), asked, b.usage().damaged), (Mended::Whole, 3, 0));
    assert!(all(&b, &id) == whole && all(&Blobs::open(&d.0).unwrap(), &id) == whole);
}
#[test]
fn a_backup_and_a_repair_take_them_as_they_are() {
    let (d, e, f) = (Dir::new("packedfrom"), Dir::new("packedto"), Dir::new("packedsaved"));
    let b = Blobs::open(&d.0).unwrap();
    b.compress();
    let files: Vec<(Id, Vec<u8>)> = [text(1, 3 * PIECE + 5), noise(700), text(2, 700)].into_iter().map(|c| (put(&b, &c), c)).collect();
    let v = &b.volumes().unwrap()[0];
    let mut o = front(77, b.may_be_packed()).to_vec();
    for p in b.pieces(v.id, 0, v.bytes, true).unwrap() {
        let at = o.len() as u64;
        assert!(b.copy_piece(v.id, &p, 77, at, &mut o).unwrap().is_some());
    }
    assert_eq!(o.len() as u64, v.bytes);
    assert!(sound(77, &mut &o[..], &mut |_| {}).unwrap().bad.is_empty());
    std::fs::create_dir(e.0.join(DIR)).unwrap();
    std::fs::write(volume_file(&e.0, 77), &o).unwrap();
    let saved = repair(&d.0, &f.0).unwrap();
    assert!(saved.bad.is_empty());
    for b in [Blobs::open(&e.0).unwrap(), saved.blobs] {
        assert!(files.iter().all(|(id, c)| all(&b, id) == *c));
    }
}
/// Files of one kind: what they share does not get smaller by itself.
fn letters(n: usize) -> Vec<Vec<u8>> {
    let (font, logo) = (noise(30_000), noise(12_000));
    (0..n as u64).map(|i| [&text(i, 300)[..], &font, &text(i * 7, 200 + i as usize % 90), &logo, b"end"].concat()).collect()
}
#[test]
fn what_files_share_is_stored_once() {
    let d = Dir::new("shared");
    let b = Blobs::open(&d.0).unwrap();
    b.compress();
    let mut files: Vec<(Id, Vec<u8>)> = letters(120).into_iter().map(|c| (put(&b, &c), c)).collect();
    let before = b.usage();
    assert!(before.used > before.live / 10 * 9);
    // (the newest volume is only written anew once it is left alone)
    tidy(&b);
    tidy(&b);
    let u = b.usage();
    assert!(u.used < u.live / 5 && u.live == before.live && u.damaged == 0, "{u:?}");
    // One that comes now has it from the beginning, also after a start. (Of 42 KB. What lies between a cut and other bytes is not shared.)
    let more = [&files[3].1[..], b"another"].concat();
    let id = put(&b, &more);
    assert!(b.known(|k| k.blobs[&id].spots[0].stored) < 12_000);
    files.push((id, more));
    drop(b);
    let b = Blobs::open(&d.0).unwrap();
    assert!(files.iter().all(|(id, c)| all(&b, id) == *c));
    b.compress();
    tidy(&b);
    let more = [&files[4].1[..], b"and another"].concat();
    let used = b.usage().used;
    files.push((put(&b, &more), more));
    assert!(b.usage().used < used + 12_000);
    // nor does a copy take more
    let (used, (from, c)) = (b.usage().used, files.last().unwrap().clone());
    files.push((b.copy(&from).unwrap().unwrap().0, c));
    assert!(b.usage().used < used + 12_000);
    // a volume that is written anew takes its dictionary along
    let gone: Vec<Id> = files.iter().take(90).map(|f| f.0).collect();
    b.remove(&gone);
    files.drain(..90);
    b.close(&mut b.tail.lock().unwrap()).unwrap();
    tidy(&b);
    b.check_some(u64::MAX).unwrap();
    assert_eq!((b.count(), b.usage().damaged), (files.len(), 0));
    // copies for a backup, and a repair, need no dictionary
    let e = Dir::new("sharedto");
    std::fs::create_dir(e.0.join(DIR)).unwrap();
    let mut o = front(77, b.may_be_packed()).to_vec();
    for v in b.volumes().unwrap() {
        for p in b.pieces(v.id, 0, v.bytes, true).unwrap() {
            let at = o.len() as u64;
            let new = b.copy_piece(v.id, &p, 77, at, &mut o).unwrap().unwrap();
            assert_eq!((new.id, new.len, new.at, new.end()), (p.id, p.len, at, o.len() as u64));
        }
    }
    std::fs::write(volume_file(&e.0, 77), &o).unwrap();
    let f = Dir::new("sharedsaved");
    drop(b);
    let saved = repair(&d.0, &f.0).unwrap();
    assert!(saved.bad.is_empty());
    for b in [Blobs::open(&e.0).unwrap(), saved.blobs, Blobs::open(&d.0).unwrap()] {
        assert!(b.count() == files.len() && files.iter().all(|(id, c)| all(&b, id) == *c));
    }
}
#[test]
fn a_damaged_dictionary_has_a_double() {
    let d = Dir::new("sharedhurt");
    let b = Blobs::open(&d.0).unwrap();
    b.compress();
    let files: Vec<(Id, Vec<u8>)> = letters(60).into_iter().map(|c| (put(&b, &c), c)).collect();
    tidy(&b);
    tidy(&b);
    let (path, at) = b.known(|k| k.volumes.values().find_map(|v| Some((v.path.clone(), *v.shared.lock().unwrap().values().next()?))).unwrap());
    drop(b);
    let hit = |off: u32| std::fs::File::options().write(true).open(&path).unwrap().write_all_at(&[0xEE; 50], off as u64 + 300).unwrap();
    // (what other tests or a reader have in memory must not help)
    super::super::shared::forget();
    hit(at.0);
    let b = Blobs::open(&d.0).unwrap();
    assert!(files.iter().all(|(id, c)| all(&b, id) == *c));
    b.check_some(u64::MAX).unwrap();
    assert_eq!(b.usage().damaged, 0);
    hit(at.1);
    super::super::shared::forget();
    b.check_some(u64::MAX).unwrap();
    b.check_some(u64::MAX).unwrap();
    assert_eq!(b.usage().damaged, 60);
    // another member has what was in them
    for (id, c) in &files {
        assert_eq!(b.mend(id, false, &mut |from, to| Some(c[from as usize..to as usize].to_vec())).unwrap(), Mended::Whole);
    }
    super::super::shared::forget();
    assert!(b.usage().damaged == 0 && files.iter().all(|(id, c)| all(&b, id) == *c));
}
/// The same where the volume has no list, so that a start finds the damage, and with its first bytes gone.
#[test]
fn a_start_finds_damaged_dictionaries() {
    let d = Dir::new("sharedstart");
    let b = Blobs::open(&d.0).unwrap();
    b.compress();
    let files: Vec<(Id, Vec<u8>)> = letters(60).into_iter().map(|c| (put(&b, &c), c)).collect();
    tidy(&b);
    tidy(&b);
    let (path, at) = b.known(|k| k.volumes.values().find_map(|v| Some((v.path.clone(), *v.shared.lock().unwrap().values().next()?))).unwrap());
    assert!(b.known(|k| k.volumes.values().all(|v| !v.full())));
    drop(b);
    let write = |bytes: &[u8], off: u64| std::fs::File::options().write(true).open(&path).unwrap().write_all_at(bytes, off).unwrap();
    write(&[0; 64], 0);
    write(&[0xEE; 50], at.0 as u64 + 300);
    let b = Blobs::open(&d.0).unwrap();
    super::super::shared::forget();
    assert!(files.iter().all(|(id, c)| all(&b, id) == *c));
    b.mend_headers().unwrap();
    assert_eq!(formats(&b), [FORMAT]);
    drop(b);
    // the head of the other one
    write(&[0xEE; 5], at.1 as u64 + 9);
    let b = Blobs::open(&d.0).unwrap();
    super::super::shared::forget();
    b.compress();
    // (nothing is written anew before it is known whether a file needs what is there)
    tidy(&b);
    assert!(path.exists() && b.count() == 60);
    b.check_some(u64::MAX).unwrap();
    b.check_some(u64::MAX).unwrap();
    assert_eq!(b.usage().damaged, 60);
    for (id, c) in &files {
        assert_eq!(b.mend(id, false, &mut |from, to| Some(c[from as usize..to as usize].to_vec())).unwrap(), Mended::Whole);
    }
    b.all_there();
    tidy(&b);
    super::super::shared::forget();
    for b in [&b, &Blobs::open(&d.0).unwrap()] {
        assert!(b.usage().damaged == 0 && files.iter().all(|(id, c)| all(b, id) == *c));
    }
}
