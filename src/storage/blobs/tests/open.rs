//! What a start and the checks make of volumes that are whole, cut short or damaged.
use super::super::volume::{HEAD, HEADER, Head, PIECE};
use super::super::walk::Found;
use super::*;
use crate::base::sys::FileExt;
use std::fs::File;
use std::ops::Range;
use std::sync::atomic::Ordering::Relaxed;

/// Ends the volume that is written to, as when it is full.
fn close(b: &Blobs) {
    b.tail.lock().unwrap().vol.take().unwrap().close().unwrap();
}
/// The one volume in a directory.
fn only(d: &Dir) -> PathBuf {
    let mut all = std::fs::read_dir(d.0.join(DIR)).unwrap();
    let p = all.next().unwrap().unwrap().path();
    assert!(all.next().is_none());
    p
}
/// Blobs of a few bytes, with the content of each and where its record is.
fn some(b: &Arc<Blobs>) -> Vec<(Id, Vec<u8>, Range<usize>)> {
    let one = |n: usize| {
        let content: Vec<u8> = (0..n).map(|i| (i * 7 + n) as u8 | 1).collect();
        let id = put(b, &content);
        let off = b.known(|k| k.blobs[&id].spots[0].off) as usize;
        (id, content, off..off + (HEAD + n).next_multiple_of(8))
    };
    [5, 0, 41, 8, 100].map(one).into()
}
/// Runs `f` on the same volume with other bytes, each time in a directory of its own.
fn with(from: &Path, name: &str, bytes: &[u8], f: impl FnOnce(&Dir, &Path)) {
    let d = Dir::new(name);
    std::fs::create_dir(d.0.join(DIR)).unwrap();
    let p = d.0.join(DIR).join(from.file_name().unwrap());
    std::fs::write(&p, bytes).unwrap();
    f(&d, &p)
}
#[test]
fn cut_anywhere() {
    let d = Dir::new("cut");
    let b = Blobs::open(&d.0).unwrap();
    let blobs = some(&b);
    drop(b);
    let (path, whole) = (only(&d), std::fs::read(only(&d)).unwrap());
    for cut in (0..=whole.len()).filter(|&n| n == 0 || n >= HEADER as usize) {
        // the file ends there, or what comes next never got to the disk, or is something else
        let more = whole.len() - cut;
        for tail in [vec![], vec![0; more], vec![0xA5; more]] {
            let now = [&whole[..cut], &tail].concat();
            with(&path, "cut-to", &now, |d, _| {
                if cut == 0 && tail.first() == Some(&0xA5) {
                    return; // no header at all is damage
                }
                let there = |b: &Arc<Blobs>| {
                    for (id, content, at) in &blobs {
                        // (the zeros that fill a record up may be missing if zeros follow)
                        let need = at.start + HEAD + content.len();
                        if at.end <= cut {
                            assert_eq!(all(b, id), *content, "cut at {cut}");
                        } else if now.get(at.start..need) != Some(&whole[at.start..need]) {
                            // (what is cut off may happen to be what has come in its place)
                            // (with its head there, it is known to be damaged: a file may have needed it)
                            assert!(b.len(id).is_none() || b.hurt().iter().any(|h| h.id == *id), "cut at {cut}, but there is {at:?}");
                        }
                    }
                };
                let b = Blobs::open(&d.0).unwrap();
                there(&b);
                let new = put(&b, b"new");
                drop(b);
                let b = Blobs::open(&d.0).unwrap();
                there(&b);
                assert_eq!(all(&b, &new), b"new");
            });
        }
    }
}
#[test]
fn damage_hides_nothing_else() {
    let d = Dir::new("middle");
    let b = Blobs::open(&d.0).unwrap();
    let blobs = some(&b);
    let whole = std::fs::read(only(&d)).unwrap();
    close(&b);
    let listed = std::fs::read(only(&d)).unwrap();
    drop(b);
    assert!(listed.starts_with(&whole) && listed.len() > whole.len());
    for at in HEADER as usize..whole.len() {
        for full in [false, true] {
            let mut bytes = if full { listed.clone() } else { whole.clone() };
            bytes[at] ^= 0x10;
            with(&only(&d), "middle-of", &bytes, |d, _| {
                let b = Blobs::open(&d.0).unwrap();
                b.check_some(u64::MAX).unwrap();
                for (id, content, rec) in &blobs {
                    let hit = (rec.start..rec.start + HEAD + content.len()).contains(&at);
                    let hurt = b.hurt().iter().any(|h| h.id == *id);
                    // (without a list nobody knows what a damaged head was about)
                    let known = full || at >= rec.start + HEAD;
                    assert_eq!((b.len(id).is_some(), hurt), (known || !hit, known && hit), "byte {at}, {rec:?}");
                    if !hit {
                        assert_eq!(all(&b, id), *content);
                    } else if known && !content.is_empty() {
                        assert_eq!(b.read(id, 0, 1).unwrap().read(&mut [0]).unwrap_err().kind(), std::io::ErrorKind::InvalidData);
                    }
                }
                let hurt = b.hurt();
                b.remove(&hurt.iter().map(|h| h.id).collect::<Vec<_>>());
                assert_eq!(b.usage().damaged, 0);
            });
        }
    }
}
/// What is damaged stays on the disk until somebody has said that no file needs it, whatever is stored and cleaned meanwhile.
#[test]
fn damage_is_kept() {
    for (in_head, last) in [(false, false), (false, true), (true, false), (true, true)] {
        let d = Dir::new("kept");
        let b = Blobs::open(&d.0).unwrap();
        let blobs = some(&b);
        drop(b);
        let path = only(&d);
        let mut bytes = std::fs::read(&path).unwrap();
        let hit = &blobs[if last { 4 } else { 2 }];
        bytes[hit.2.start + if in_head { 9 } else { HEAD }] ^= 1;
        std::fs::write(&path, &bytes).unwrap();
        let b = Blobs::open(&d.0).unwrap();
        // all others are deleted, and there is no reason to keep the volume but this one
        b.remove(&blobs.iter().filter(|x| x.0 != hit.0).map(|x| x.0).collect::<Vec<_>>());
        while b.tidy().unwrap() {}
        let new = put(&b, b"new");
        close(&b);
        put(&b, b"newer");
        b.write_lists().unwrap();
        while b.tidy().unwrap() {}
        assert!(std::fs::read(&path).unwrap()[hit.2.clone()] == bytes[hit.2.clone()], "{in_head} {last}");
        drop(b);
        let b = Blobs::open(&d.0).unwrap();
        b.check_some(u64::MAX).unwrap();
        assert_eq!((all(&b, &new), b.usage().damaged), (b"new".to_vec(), !in_head as u64));
        // nobody needs it
        b.all_there();
        b.remove(&blobs.iter().map(|x| x.0).chain([new]).collect::<Vec<_>>());
        while b.tidy().unwrap() {}
        assert!(!path.exists() && b.usage().damaged == 0);
    }
}
/// A damaged beginning takes nothing away, and is put right.
#[test]
fn a_damaged_header() {
    let d = Dir::new("header");
    let b = Blobs::open(&d.0).unwrap();
    let blobs = some(&b);
    drop(b);
    let (path, whole) = (only(&d), std::fs::read(only(&d)).unwrap());
    let there = |b: &Arc<Blobs>| assert!(blobs.iter().all(|(id, content, _)| all(b, id) == *content));
    for at in (0..HEADER as usize).filter(|a| *a != 8) {
        let mut bytes = whole.clone();
        bytes[at] ^= 0x10;
        std::fs::write(&path, &bytes).unwrap();
        there(&Blobs::open(&d.0).unwrap());
    }
    std::fs::write(&path, [&[0; HEADER as usize][..], &whole[HEADER as usize..]].concat()).unwrap();
    let b = Blobs::open(&d.0).unwrap();
    there(&b);
    b.mend_headers().unwrap();
    drop(b);
    let mut now = std::fs::read(&path).unwrap();
    assert!(super::super::Volume::open(&path).unwrap().is_some_and(|v| !v.headless.load(Relaxed)));
    // (when it was begun is not known any more)
    now[24..32].copy_from_slice(&whole[24..32]);
    assert!(now[..56] == whole[..56] && now[64..] == whole[64..]);
    // nothing in it can be read: it stays, and the server starts
    std::fs::write(&path, vec![5; 3000]).unwrap();
    let b = Blobs::open(&d.0).unwrap();
    let new = put(&b, b"new");
    assert!(all(&b, &new) == b"new" && b.usage().blobs == 1 && std::fs::read(&path).unwrap() == vec![5; 3000]);
}
#[test]
fn wrong_lists() {
    let d = Dir::new("list");
    let b = Blobs::open(&d.0).unwrap();
    let blobs = some(&b);
    let end = b.volumes().unwrap()[0].bytes as usize;
    close(&b);
    let v = b.volumes().unwrap();
    assert!(v[0].full && v[0].bytes == end as u64 && b.usage().dead == 0);
    drop(b);
    let (path, whole) = (only(&d), std::fs::read(only(&d)).unwrap());
    let check = |bytes: &[u8]| {
        with(&path, "list-of", bytes, |d, _| {
            for _ in 0..2 {
                let b = Blobs::open(&d.0).unwrap();
                assert!(blobs.iter().all(|(id, content, _)| all(&b, id) == *content));
                let new = put(&b, b"new");
                assert_eq!(all(&Blobs::open(&d.0).unwrap(), &new), b"new");
            }
        })
    };
    for at in end..whole.len() {
        let mut bytes = whole.clone();
        bytes[at] ^= 1;
        check(&bytes);
        check(&whole[..at]);
    }
}
/// A list of several blocks, volumes without one, and blobs in more than one volume.
#[test]
fn lists_are_made_up_for() {
    let d = Dir::new("many");
    let b = Blobs::open(&d.0).unwrap();
    let ids: Vec<Id> = (0..20_000u32).map(|i| std::array::from_fn(|k| if k < 4 { i.to_be_bytes()[k] } else { 1 })).collect();
    ids.iter().for_each(|id| _ = b.append(*id, 0, true, &id[..4]).unwrap());
    let mut long = b.begin();
    long.add(&vec![3; PIECE + 1]).unwrap();
    close(&b);
    let long = long.finish().unwrap().0;
    let first = b.volumes().unwrap().remove(0);
    drop(b);
    let there = |b: &Arc<Blobs>| {
        assert_eq!(b.usage().blobs, 20_001);
        assert!(ids.iter().all(|id| all(b, id) == id[..4]) && all(b, &long) == vec![3; PIECE + 1]);
    };
    let with_list = std::fs::read(&first.path).unwrap();
    there(&Blobs::open(&d.0).unwrap());
    File::options().write(true).open(&first.path).unwrap().set_len(first.bytes).unwrap();
    let b = Blobs::open(&d.0).unwrap();
    there(&b);
    let link = d.0.join("backup");
    std::fs::hard_link(&first.path, &link).unwrap();
    b.write_lists().unwrap();
    assert_eq!(std::fs::metadata(&link).unwrap().len(), first.bytes);
    std::fs::remove_file(&link).unwrap();
    b.write_lists().unwrap();
    there(&b);
    assert!(std::fs::read(&first.path).unwrap() == with_list && b.known(|k| k.volumes.values().filter(|v| v.full()).count()) == 1);
    there(&Blobs::open(&d.0).unwrap());
}
/// A stored file may contain a volume. Its records are nobody's, also when the head of the piece that holds them is damaged.
#[test]
fn volumes_in_files() {
    let d = Dir::new("inside");
    let b = Blobs::open(&d.0).unwrap();
    let blobs = some(&b);
    let copy = put(&b, &std::fs::read(only(&d)).unwrap());
    let (last, off) = (put(&b, b"last"), b.known(|k| k.blobs[&copy].spots[0].off));
    drop(b);
    File::options().write(true).open(only(&d)).unwrap().write_all_at(&[0], off as u64).unwrap();
    let b = Blobs::open(&d.0).unwrap();
    assert!(b.len(&copy).is_none() && all(&b, &last) == b"last" && b.usage().blobs == blobs.len() as u64 + 1);
    let mut good = 0;
    let v = b.known(|k| k.volumes.values().next().unwrap().clone());
    v.walk(HEADER, v.end(), true, &mut |f| {
        good += matches!(f, Found::Good(..)) as usize;
        true
    });
    assert_eq!(good, blobs.len() + 1);
    let h = Head { id: copy, n: 0, last: true, len: 3, raw: 0, sum: 0 };
    let at = |vol, off| Head::read(&h.write(7, 64), vol, off);
    assert!(at(7, 64) == Some(h) && at(7, 72).is_none() && at(8, 64).is_none());
}
/// A volume that could not be flushed ends, and a power cut may have left of it heads without their contents. Such a piece must not take the
/// place of the one that it is a copy of.
/// A backup that ends within the last piece of a file: opening it makes the volume longer, and then the piece seems to be there.
#[test]
fn what_a_copy_lacks_is_told_from_damage() {
    let d = Dir::new("lacks");
    let b = Blobs::open(&d.0).unwrap();
    let blobs = some(&b);
    let (long, last) = (put(&b, &vec![7; PIECE + 50]), blobs[4].2.clone());
    let vol = b.known(|k| k.blobs[&long].spots[0].vol);
    drop(b);
    let (path, whole) = (only(&d), std::fs::read(only(&d)).unwrap());
    let ends = |n: usize| std::collections::HashMap::from([(vol, n as u64)]);
    with(&path, "lacks-some", &whole[..last.start + HEAD + 9], |d, _| {
        let b = Blobs::open(&d.0).unwrap();
        assert!(b.len(&blobs[4].0) == Some(100) && b.is_cut_off(&blobs[4].0, &ends(last.start + HEAD + 9)));
        // had all of it come, it would be damaged
        assert!(!b.is_cut_off(&blobs[4].0, &ends(last.end)) && !b.is_cut_off(&blobs[2].0, &ends(last.end)));
    });
    // the same for one of two pieces, and then the first of them is damaged too
    let mut cut = whole[..whole.len() - 20].to_vec();
    for hurt in [false, true] {
        cut[last.end + HEAD + 1] ^= hurt as u8;
        with(&path, "lacks-end", &cut, |d, _| {
            let b = Blobs::open(&d.0).unwrap();
            assert!(b.len(&long) == Some(PIECE as u64 + 50) && b.is_cut_off(&long, &ends(cut.len())) != hurt);
        });
    }
}
#[test]
fn what_never_got_to_the_disk_replaces_nothing() {
    let d = Dir::new("unflushed");
    let b = Blobs::open(&d.0).unwrap();
    let id = put(&b, b"content");
    close(&b);
    let copy = b.append(id, 0, true, b"content").unwrap();
    let path = b.known(|k| k.volumes[&{ copy.vol }].path.clone());
    b.tail.lock().unwrap().vol = None; // as flush() does after an error
    let other = put(&b, b"other");
    drop(b);
    File::options().write(true).open(path).unwrap().write_all_at(&[0; 7], (copy.off as usize + HEAD) as u64).unwrap();
    let b = Blobs::open(&d.0).unwrap();
    assert_eq!((all(&b, &id), all(&b, &other)), (b"content".to_vec(), b"other".to_vec()));
}
#[test]
fn a_flush_that_failed_is_not_made_up_for() {
    let d = Dir::new("failed");
    let b = Blobs::open(&d.0).unwrap();
    let spot = b.append([7; 12], 0, true, b"content").unwrap();
    let v = b.known(|k| k.volumes[&{ spot.vol }].clone());
    *v.failed.lock().unwrap() = true; // flush() has just been told so, and before it can say more, the volume ends
    assert!(b.close(&mut b.tail.lock().unwrap()).is_err() && !b.known(|k| k.safe(&[spot])));
}
#[test]
fn checks_go_round() {
    let d = Dir::new("round");
    let b = Blobs::open(&d.0).unwrap();
    let blobs = some(&b);
    close(&b);
    let more = some(&b);
    let (first, second) = (b.volumes().unwrap().remove(0), b.volumes().unwrap().remove(1));
    let spoil = |path: &Path, at: usize| File::options().write(true).open(path).unwrap().write_all_at(&[0], at as u64).unwrap();
    (0..50).for_each(|_| b.check_some(1).unwrap());
    assert!(b.hurt().is_empty());
    spoil(&first.path, blobs[4].2.start + HEAD);
    spoil(&second.path, more[2].2.start + HEAD);
    (0..13).for_each(|_| b.check_some(1).unwrap());
    let mut found: Vec<Id> = b.hurt().iter().map(|h| h.id).collect();
    found.sort();
    assert_eq!(found, [blobs[4].0, more[2].0]);
}
#[test]
fn repaired() {
    let (d, to) = (Dir::new("from"), Dir::new("to"));
    let b = Blobs::open(&d.0).unwrap();
    let blobs = some(&b);
    close(&b);
    let long = vec![9; 2 * PIECE + 3];
    let (id, small) = (put(&b, &long), put(&b, b"small"));
    let paths: Vec<PathBuf> = b.volumes().unwrap().into_iter().map(|v| v.path).collect();
    drop(b);
    let mut bytes = std::fs::read(&paths[0]).unwrap();
    bytes[0] = 0; // the beginning, a head and a content
    bytes[blobs[1].2.start] ^= 1;
    bytes[blobs[2].2.start + HEAD] ^= 1;
    std::fs::write(&paths[0], &bytes).unwrap();
    let s = repair(&d.0, &to.0).unwrap();
    assert_eq!(s.bad.len(), 2, "{:?}", s.bad);
    for b in [s.blobs, Blobs::open(&to.0).unwrap()] {
        assert!(all(&b, &id) == long && all(&b, &small) == b"small" && b.usage().blobs == 5 && b.usage().dead == 0);
        for (i, (id, content, _)) in blobs.iter().enumerate() {
            assert_eq!(b.len(id).is_some(), i != 1 && i != 2);
            assert!(b.len(id).is_none() || all(&b, id) == *content);
        }
    }
    assert_eq!(std::fs::read(&paths[0]).unwrap(), bytes);
    bytes[0] = b'K';
    bytes[8] = 200;
    std::fs::write(&paths[0], &bytes).unwrap();
    assert!(repair(&d.0, &Dir::new("to-2").0).is_err_and(|e| e.to_string().contains("newer version")));
}
/// A backup may give a volume another id. (It does so in the header alone.)
#[test]
fn another_id() {
    let (d, to) = (Dir::new("id"), Dir::new("id-to"));
    let b = Blobs::open(&d.0).unwrap();
    let mut blobs = some(&b);
    let v = b.volumes().unwrap().remove(0);
    drop(b);
    let id = v.id + 7;
    let mut bytes = std::fs::read(&v.path).unwrap();
    bytes[16..24].copy_from_slice(&id.to_le_bytes());
    bytes[32..40].copy_from_slice(&v.id.to_le_bytes());
    let sum = crate::types::bson::hash_bytes(2, &bytes[..56]);
    bytes[56..64].copy_from_slice(&sum.to_le_bytes());
    std::fs::remove_file(&v.path).unwrap();
    let path = d.0.join(DIR).join(format!("{id:016x}.vol"));
    std::fs::write(&path, bytes).unwrap();
    for _ in 0..3 {
        let b = Blobs::open(&d.0).unwrap();
        assert!(blobs.iter().all(|(id, content, _)| all(&b, id) == *content));
        blobs.extend(some(&b));
        if blobs.len() > 10 && b.tail.lock().unwrap().vol.is_some() {
            close(&b);
        }
    }
    File::options().write(true).open(&path).unwrap().write_all_at(b"x", 0).unwrap();
    let b = repair(&d.0, &to.0).unwrap().blobs;
    assert!(blobs.iter().all(|(id, content, _)| all(&b, id) == *content));
}
/// Not a test but a measurement: cargo test --release million -- --ignored --nocapture
#[test]
#[ignore]
fn million_small_files() {
    let d = Dir::new("million");
    let b = Blobs::open(&d.0).unwrap();
    for _ in 0..1_000_000 {
        b.append(crate::types::bson::new_oid(), 0, true, &[1; 300]).unwrap();
    }
    close(&b);
    drop(b);
    let (before, start) = (crate::base::sys::own_kb(), std::time::Instant::now());
    let b = Blobs::open(&d.0).unwrap();
    let (took, after) = (start.elapsed(), crate::base::sys::own_kb());
    println!("{:?}: opened in {took:?}, {} bytes for each", b.usage(), (after - before) * 1024 / 1_000_000);
    assert_eq!(b.usage().blobs, 1_000_000);
}
