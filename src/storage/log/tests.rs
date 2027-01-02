use std::io::Write as _;
use crate::types::bson::Write as _;
use std::sync::mpsc;
use crate::base::sys;
use crate::base::sys::{FileExt, names, private};
use crate::types::bson::{hash_bytes, rd32};
use std::fs::File;
use std::path::Path;
use std::time::{Duration, Instant};
use super::{CHUNK, DEL, FEATURES, FORMAT, Log, MAGIC_1, NOTE, OP, PUT, RHDR, SEG, SHDR, SPINS, STAMP, packed};
use super::memory::{ask, in_memory};
use super::record::{Fold, Place, checksum, fold, fold_1, rec_size, sum_extras, sum_stamp};
use super::recover::readable;
use std::sync::atomic::Ordering::*;

/// A file that only looks like a segment by its name is not ours to delete.
#[test]
fn foreign_files_stay() {
    let dir = std::env::temp_dir().join(format!("kalkidb-foreign-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("20250101.seg");
    std::fs::write(&file, b"somebody's data ".repeat(1000)).unwrap();
    let log = Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| {}, |_| {}).unwrap();
    drop(log);
    let there = file.exists();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(there);
}
/// A deleted file has no name left, however many it had, while a handle to it stays of use.
#[test]
fn deleted_files_are_noticed() {
    let dir = std::env::temp_dir().join(format!("kalkidb-names-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (one, two) = (dir.join("one"), dir.join("two"));
    let f = private(&one).unwrap();
    assert_eq!(names(&f).unwrap(), 1);
    std::fs::hard_link(&one, &two).unwrap();
    assert_eq!(names(&f).unwrap(), 2);
    [&one, &two].iter().for_each(|p| std::fs::remove_file(p).unwrap());
    assert_eq!(names(&f).unwrap(), 0); // (Wine still counts them)
    drop(f); // the directory of an open file can't go on every system
    std::fs::remove_dir_all(&dir).unwrap();
}
/// The server is killed after it has made a segment and before it has written into the one before where that ends. When the newer one
/// is cleaned away, the older one has to know.
#[test]
fn a_full_segment_knows_its_end() {
    if !sys::DIRECT {
        return; // a full segment is as long as its records are
    }
    let dir = std::env::temp_dir().join(format!("kalkidb-ends-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let open = || Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| {}, |_| {}).unwrap();
    let log = open();
    let data = vec![7; SEG as usize / 8];
    (0..10).for_each(|i| _ = log.put(PUT, 1, i, &data).unwrap());
    log.close();
    drop(log);
    let seg = dir.join("00000.seg");
    let end = || rd32(&std::fs::read(&seg).unwrap()[44..]);
    let right = end();
    assert!(right as u64 > SEG / 8 * 7);
    // both as it was left by the crash, and after a start that has cut it but not said so
    for cut in [false, true] {
        let f = File::options().read(true).write(true).open(&seg).unwrap();
        f.write_all_at(&[0; 4], 44).unwrap();
        f.set_len(if cut { sys::fit(right as u64) } else { SEG }).unwrap();
        drop(f);
        drop(open());
        assert_eq!(end(), right);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
/// A name is free at once, and what whoever still has the file open reads there stays.
#[test]
fn removed_files_leave_their_name() {
    let dir = std::env::temp_dir().join(format!("kalkidb-removed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (one, two) = (dir.join("one"), dir.join("two"));
    std::fs::write(&one, "old").unwrap();
    std::fs::hard_link(&one, &two).unwrap();
    let open = File::open(&two).unwrap();
    sys::remove(&one).unwrap();
    assert!(!one.exists());
    private(&one).unwrap().write_all(b"new").unwrap();
    assert_eq!(std::fs::read(&two).unwrap(), b"old");
    drop(open);
    std::fs::remove_dir_all(&dir).unwrap();
}
/// On a slow disk zeros go behind the records. They must cover none, and leave a full segment as long as its records are.
#[test]
fn zeros_stay_behind_the_records() {
    let dir = std::env::temp_dir().join(format!("kalkidb-zeros-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let log = Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| {}, |_| {}).unwrap();
    if sys::DIRECT || !sys::IN_PLACE || log.uncounted.is_some() {
        return std::fs::remove_dir_all(&dir).unwrap(); // no records are written to the file, or it is btrfs or APFS, where this is of no use
    }
    for i in 0..200 {
        log.took.store(SPINS, Relaxed);
        log.put(PUT, 1, i, &[7; 700]).unwrap();
        log.sync();
    }
    let filled = |log: &Log| log.tail.lock().unwrap().filled;
    assert!(filled(&log) > 200 * 700);
    // the segment fills up between the choice of a place and the writing
    log.put(PUT, 1, 200, &[7; 700]).unwrap();
    log.push();
    let (file, slot, end, room) = { let t = log.tail.lock().unwrap(); (t.file.clone(), t.slot, t.pos, t.alloc) };
    let one = log.push_lock.lock().unwrap();
    log.turn().unwrap();
    log.fill(&file, end.next_multiple_of(4096), room);
    assert_eq!((std::fs::metadata(log.path(slot)).unwrap().len(), filled(&log)), (end, 0));
    drop(one);
    log.put(PUT, 1, 201, &[7; 700]).unwrap();
    log.close();
    drop(log);
    let mut found = vec![];
    let log = Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, r| found.push((r.rid, r.data == [7; 700])), |_| {}).unwrap();
    drop(log);
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(found, (0..202).map(|i| (i, true)).collect::<Vec<_>>());
}
/// Only what is missing from memory of the log itself counts, not that the process had to wait for something.
#[test]
fn missing_data_is_noticed() {
    let dir = std::env::temp_dir().join(format!("kalkidb-lacks-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let log = Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| {}, |_| {}).unwrap();
    assert_eq!(log.lacks_some(1), Some(false));
    let first = log.put(PUT, 1, 1, &[7; 1000]).unwrap().off;
    (2..2000).for_each(|i| _ = log.put(PUT, 1, i, &[7; 1000]).unwrap());
    log.sync();
    assert_eq!(log.lacks_some(1), Some(false));
    let slot = (first / SEG) as usize;
    log.forget(slot, &File::open(log.path(slot)).unwrap(), 0, CHUNK);
    // (some file systems keep it all in memory)
    let there = in_memory(log.addr(first) as usize, 1);
    assert_eq!(log.lacks_some(1), Some(!there));
    let still = log.reading.write().unwrap();
    assert_eq!(log.lacks_some(1), None);
    drop(still);
    drop(log);
    std::fs::remove_dir_all(&dir).unwrap();
}
/// After a start that has not read the files, what is read is checked soon, and not each time from then on.
#[test]
fn what_is_read_is_soon_checked() {
    let dir = std::env::temp_dir().join(format!("kalkidb-awaits-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let log = Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| {}, |_| {}).unwrap();
    let mut data = vec![7; 1000];
    data[..4].copy_from_slice(&1000u32.to_le_bytes());
    let off = log.put(PUT, 1, 1, &data).unwrap().off;
    log.info(off).unsure.store(true, Relaxed); // as open_known() leaves it
    assert!(!log.awaits_check()); // nobody has read any of it
    assert_eq!(log.data(off), &data[..]);
    assert!(log.awaits_check());
    while log.awaits_check() {
        assert_eq!(log.check_some(), None);
    }
    assert!(!log.info(off).unsure.load(Relaxed));
    drop(log);
    std::fs::remove_dir_all(&dir).unwrap();
}
/// Parts of several logs may be asked for in one go, those below the newest log's mapping too.
#[test]
fn parts_of_another_log_can_be_asked_for() {
    let dir = std::env::temp_dir().join(format!("kalkidb-ask-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let log = Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| {}, |_| {}).unwrap();
    ask(&mut vec![(4096, 4096), (8192, 4096)]);
    drop(log);
    std::fs::remove_dir_all(&dir).unwrap();
}
/// Compressed segments show the same records: at once, after a start, to who reads while blocks come and go, and after a cut.
#[test]
fn compressed_segments_read_the_same() {
    if !sys::COMPRESSES {
        return; // the server refuses to compress there
    }
    let dir = std::env::temp_dir().join(format!("kalkidb-packed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut n = 0;
    let open = |cut, n: &mut usize| Log::open(dir.to_str().unwrap(), cut, &mut [], |_, _, _| *n += 1, |_| {}).unwrap();
    let log = open(None, &mut n);
    log.replicate();
    log.tail.lock().unwrap().writing = Some(1);
    let doc = |i: u32| {
        use crate::types::bson::Write;
        let mut d = vec![];
        let all = d.begin();
        d.i32("_id", i as i32);
        d.str("text", &format!("number {i} ").repeat(i as usize % 50 * 20));
        d.end(all);
        d
    };
    let mut all: Vec<Place> = vec![];
    while all.last().is_none_or(|p| p.off < 2 * SEG) {
        let i = all.len() as u32;
        let mut g = log.group(1 << 20, 1, false).unwrap();
        all.push(g.put(PUT, 1, i, &doc(i), 0, 0, &[], true));
    }
    log.sync();
    let same = |log: &Log, i: usize| {
        let r = log.rec(all[i].off);
        assert!(r.rid == i as u32 && r.data == doc(i as u32) && r.stamp().unwrap().ts == all[i].ts, "record {i}");
    };
    let before = log.rec(all[7].off); // someone reads it all along
    for slot in 0..2 {
        assert!(log.shrink(slot, slot as u64 + 1, false).unwrap() && log.packs.is_packed(slot));
    }
    let [was, now] = log.packed();
    assert!(was > 2 * SEG - (2 << 20) && now < was / 4, "{was} became {now}");
    std::thread::scope(|s| {
        for t in 0..4 {
            let (log, same, all) = (&log, &same, &all);
            s.spawn(move || (0..20_000).for_each(|i| same(log, (i * 7919 + t * 31) % all.len())));
        }
        s.spawn(|| (0..300).for_each(|i| _ = log.packs.forget(i % 2, i as u64 % 64 * (1 << 20), 4 << 20)));
        s.spawn(|| (0..100_000).for_each(|_| assert!(std::hint::black_box(before.data) == doc(7))));
    });
    assert!((0..2).all(|s| log.damage(s).is_none()));
    // who wants more at once than there is room for gets the first of it, and at least one part
    let blocks = (2 * SEG / packed::BLOCK) as usize; // in both segments, however large those are
    let part = |i: usize| (log.addr(((i * 7) % blocks) as u64 * packed::BLOCK + 4096) as usize, 100);
    let mut want: Vec<(usize, usize)> = (0..400).map(part).collect();
    log.packs.fit(&mut want, 10);
    assert_eq!(want, (0..10).map(part).collect::<Vec<_>>());
    want.insert(0, (log.addr(0) as usize, 1 << 20));
    log.packs.fit(&mut want, 10);
    assert_eq!(want.len(), 1);
    drop(log);
    let mut n = 0;
    let log = open(None, &mut n);
    assert!(n == all.len() && log.packs.is_packed(0) && log.packs.is_packed(1));
    (0..all.len()).step_by(97).for_each(|i| same(&log, i));
    drop(log);
    // a rollback into the middle of the first one, which becomes a plain file again
    let at = all.iter().position(|p| p.off > SEG / 2).unwrap();
    let mut n = 0;
    let log = open(Some(all[at].ts), &mut n);
    assert!(n == at + 1 && !log.packs.is_packed(0) && log.segs[1].seq.load(Relaxed) == 0);
    (0..=at).step_by(97).for_each(|i| same(&log, i));
    drop(log);
    let mut n = 0;
    drop(open(None, &mut n));
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(n, at + 1);
}
/// A group that a cut removes takes its entries with it.
#[test]
fn cut_entries_are_not_counted() {
    let dir = std::env::temp_dir().join(format!("kalkidb-cut-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let open = |cut| Log::open(dir.to_str().unwrap(), cut, &mut [], |_, _, _| {}, |_| {}).unwrap();
    let log = open(None);
    log.replicate();
    log.tail.lock().unwrap().writing = Some(1);
    let doc = [5, 0, 0, 0, 0];
    let write = |log: &Log, n: u32| {
        let mut g = log.group(1000, n, false).unwrap();
        (0..n).map(|i| g.put(PUT, 1, i + 1, &doc, i, 0, &[], i + 1 == n).ts).last().unwrap()
    };
    (0..3).for_each(|_| _ = write(&log, 1));
    let last = write(&log, 3);
    assert_eq!(log.entries(), 6);
    log.sync();
    drop(log);
    // in the middle of the group: all of it goes
    let log = open(Some(last - 1));
    assert_eq!(log.entries(), 3);
    // and one that a crash has cut short, which is found without being told of
    log.replicate();
    log.tail.lock().unwrap().writing = Some(1);
    write(&log, 3);
    log.sync();
    let (slot, used) = (log.active_slot(), log.segs[log.active_slot()].used.load(Relaxed) as u64);
    let path = log.path(slot);
    drop(log);
    std::fs::File::options().write(true).open(path).unwrap().set_len(used - 8).unwrap();
    std::fs::remove_file(dir.join("reached")).unwrap(); // (the flush of these never ended)
    assert_eq!(open(None).entries(), 3);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A server in no set writes groups too, without optimes: all of one is there after a crash, or nothing.
#[test]
fn groups_without_a_set() {
    let dir = std::env::temp_dir().join(format!("kalkidb-alone-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let open = || {
        let mut all = vec![];
        let log = Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, r| all.push((r.kind, r.rid)), |_| {}).unwrap();
        (log, all)
    };
    let (log, _) = open();
    let doc = [5, 0, 0, 0, 0];
    let write = |log: &Log| {
        let mut g = log.group(1000, 1, false).unwrap();
        assert!(!g.put(DEL, 1, 1, &[], 0, 0, &[], false).keep);
        g.put(PUT, 1, 2, &doc, 0, 0, &[], true);
    };
    log.put(PUT, 1, 1, &doc).unwrap();
    write(&log);
    log.sync();
    drop(log);
    let (log, all) = open();
    assert_eq!(all, [(PUT, 1), (DEL, 1), (PUT, 2)]);
    write(&log);
    log.sync();
    let (path, used) = (log.path(log.active_slot()), log.segs[log.active_slot()].used.load(Relaxed) as u64);
    drop(log);
    std::fs::File::options().write(true).open(path).unwrap().set_len(used - 8).unwrap();
    std::fs::remove_file(dir.join("reached")).unwrap(); // (the flush of these never ended)
    assert_eq!(open().1, all);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Much at once gets room for a whole segment, and what is left goes back when it is over.
#[test]
#[cfg(not(feature = "tiny-segments"))]
fn a_rush_gives_its_room_back() {
    if sys::DIRECT {
        return;
    }
    let dir = std::env::temp_dir().join(format!("kalkidb-rush-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let open = |n: &std::cell::Cell<usize>| Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| n.set(n.get() + 1), |_| {}).unwrap();
    let mut data = vec![7; 100_001];
    data[..4].copy_from_slice(&100_001u32.to_le_bytes());
    let log = open(&Default::default());
    let write = |n| (0..n).for_each(|_| _ = log.put(NOTE, 0, 0, &data).unwrap());
    write(100);
    log.push();
    let size = || std::fs::metadata(log.path(log.active_slot())).unwrap().len();
    assert_eq!(size(), SEG);
    log.tidy();
    assert_eq!(size(), SEG); // it may go on
    log.tidy();
    assert!((10_000_000..20_000_000).contains(&size()), "{}", size());
    write(1000); // into the next segment
    log.sync();
    drop(log);
    let n = std::cell::Cell::new(0);
    drop(open(&n));
    assert_eq!(n.get(), 1100);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What a write that was cut short leaves behind may look like the heads of long records. No checksum is worked out for those.
#[test]
#[cfg(not(feature = "tiny-segments"))]
fn half_a_document_is_passed_over_quickly() {
    let dir = std::env::temp_dir().join(format!("kalkidb-torn-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let open = |n: &std::cell::Cell<usize>| Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| n.set(n.get() + 1), |_| {}).unwrap();
    let log = open(&Default::default());
    (0..3).for_each(|_| _ = log.put(NOTE, 0, 0, &[5, 0, 0, 0, 0]).unwrap());
    log.sync();
    let (slot, used) = (log.active_slot(), log.segs[log.active_slot()].used.load(Relaxed) as u64);
    let path = log.path(slot);
    drop(log);
    let f = std::fs::File::options().write(true).open(path).unwrap();
    f.set_len(SEG).unwrap();
    let heads: Vec<u8> = (0..500_000).flat_map(|i| (PUT << 28 | 30_000_000 + i).to_le_bytes()).collect();
    f.write_all_at(&heads, used).unwrap();
    drop(f);
    let (n, t) = (std::cell::Cell::new(0), Instant::now());
    drop(open(&n));
    assert_eq!(n.get(), 3);
    assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A catalog change flushes the log itself. Those who wait for that flush must hear of it all the same.
#[test]
fn flushes_by_others_are_told() {
    let dir = std::env::temp_dir().join(format!("kalkidb-log-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let log = Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| {}, |_| {}).unwrap();
    let (tell, told) = mpsc::channel();
    std::thread::scope(|s| {
        s.spawn(|| log.sync_loop(|| tell.send(log.synced()).unwrap()));
        for _ in 0..20 {
            log.put(NOTE, 0, 0, &[5, 0, 0, 0, 0]).unwrap();
            let upto = log.written();
            log.sync();
            let heard = (0..20).any(|_| told.recv_timeout(Duration::from_millis(100)).is_ok_and(|n| n >= upto));
            if !heard {
                log.close();
            }
            assert!(heard, "nobody was told of a flush");
        }
        log.close();
    });
    drop(log);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Members read the newest records from memory that has not reached the file yet, and check each one.
#[test]
fn records_can_be_checked_at_once() {
    let dir = std::env::temp_dir().join(format!("kalkidb-fresh-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let log = Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| {}, |_| {}).unwrap();
    for _ in 0..2 {
        let first = log.put(NOTE, 0, 0, &[5, 0, 0, 0, 0]).unwrap().off;
        assert!(log.intact(first));
        let left = SEG - log.tail.lock().unwrap().pos;
        let mut fill = vec![0; left as usize - RHDR];
        fill[..4].copy_from_slice(&(left as u32 - RHDR as u32).to_le_bytes());
        assert!(log.put(NOTE, 0, 0, &fill).is_ok_and(|p| log.intact(p.off)));
    }
    drop(log);
    std::fs::remove_dir_all(&dir).unwrap();
}
/// The last segment may be full to its last byte. The next record then begins a new one.
#[test]
fn opens_when_the_last_segment_is_full() {
    let dir = std::env::temp_dir().join(format!("kalkidb-full-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let open = || {
        let n = std::cell::Cell::new(0);
        let log = Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| n.set(n.get() + 1), |_| {}).unwrap();
        (log, n.get())
    };
    let (log, _) = open();
    log.put(NOTE, 0, 0, &[5, 0, 0, 0, 0]).unwrap();
    let left = SEG - log.tail.lock().unwrap().pos;
    let mut fill = vec![0; left as usize - RHDR];
    fill[..4].copy_from_slice(&(left as u32 - RHDR as u32).to_le_bytes());
    log.put(NOTE, 0, 0, &fill).unwrap();
    assert_eq!(log.tail.lock().unwrap().pos, SEG);
    log.sync();
    drop(log);
    let (log, before) = open();
    log.put(NOTE, 0, 0, &[5, 0, 0, 0, 0]).unwrap();
    log.sync();
    drop(log);
    let (log, after) = open();
    assert_eq!((before, after), (2, 3));
    // who reads on finds the second segment from the first, and nothing at the end
    let walk = |mut at| {
        let mut n = 0;
        assert!(log.walk(&mut at, &mut |_, _| (n += 1, true).1));
        (n, at)
    };
    assert_eq!((walk(log.first_of(1)), walk(log.here())), ((3, log.here()), (0, log.here())));
    drop(log);
    // the same for a log that is only looked at, as a restore does
    let log = Log::look(dir.to_str().unwrap()).unwrap();
    let mut n = 0;
    assert!(log.walk(&mut log.first_of(1), &mut |_, _| (n += 1, true).1));
    assert_eq!(n, 3);
    drop(log);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Data from a newer program is refused, whatever else is new about it, and stays as it is.
#[test]
fn refuses_only_what_is_newer() {
    let dir = std::env::temp_dir().join(format!("kalkidb-format-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let open = |n: &mut usize| Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| *n += 1, |_| {}).unwrap();
    let log = open(&mut 0);
    log.put(NOTE, 0, 0, &[5, 0, 0, 0, 0]).unwrap();
    log.sync();
    drop(log);
    let seg = dir.join("00000.seg");
    let new = std::fs::read(&seg).unwrap();
    assert_eq!(new[25..32], [FORMAT, 0, 0, 0, 0, 1, 0]); // the list was there before it
    let with = |b: [u8; 7]| {
        let mut s = new.clone();
        s[25..32].copy_from_slice(&b);
        let sum = hash_bytes(1, &s[8..32]);
        s[32..40].copy_from_slice(&sum.to_le_bytes());
        std::fs::write(&seg, &s).unwrap();
        s
    };
    // with a word to those who care
    with([FORMAT, 0, 0, 0, 0, 7, 7]);
    readable(&dir).unwrap();
    let mut n = 0;
    drop(open(&mut n));
    assert_eq!(n, 1);
    // a catalog this program can't read must not be what it complains of, nor may it tidy up first
    std::fs::write(dir.join("catalog"), b"of a new kind").unwrap();
    std::fs::write(dir.join("00001.seg"), b"").unwrap();
    let first = FEATURES.trailing_ones() / 8;
    let mut unknown = [FORMAT, 0, 0, 0, 0, 0, 0];
    unknown[1 + first as usize] = 1 << (FEATURES.trailing_ones() % 8);
    for (b, says) in [([FORMAT + 1, 0, 0, 0, 0, 0, 0], &format!("file format {}", FORMAT + 1)[..]), (unknown, "features")] {
        let s = with(b);
        let e = crate::storage::store::Db::open(dir.to_str().unwrap(), false, None).err().expect("it opened newer data").to_string();
        assert!(e.contains("newer version") && e.contains(says), "{e}");
        assert!(std::fs::read(&seg).unwrap() == s && dir.join("00001.seg").exists(), "it changed newer data");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Segments of formats 0 and 1 are read as they are, and what is written next goes to a new one.
#[test]
fn goes_on_after_older_formats() {
    let dir = std::env::temp_dir().join(format!("kalkidb-older-{}", std::process::id()));
    for format in [0, 1] {
        std::fs::create_dir_all(&dir).unwrap();
        let open = |n: &mut usize| Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| *n += 1, |_| {}).unwrap();
        let log = open(&mut 0);
        log.replicate();
        log.allow(Some(1));
        log.put_op(PUT, 7, 1, &[8, 0, 0, 0, 10, b'a', 0, 0], b'i' as u32, &[1, 2, 3]).unwrap();
        log.keep(PUT, 7, 2, &[5, 0, 0, 0, 0]).unwrap();
        log.sync();
        let end = log.here().1 as usize; // the file has space beyond it
        drop(log);
        // as an older program would have written it
        let seg = dir.join("00000.seg");
        let mut s = std::fs::read(&seg).unwrap();
        s[..8].copy_from_slice(MAGIC_1);
        s[25] = format;
        let sum = hash_bytes(1, &s[8..32]);
        s[32..40].copy_from_slice(&sum.to_le_bytes());
        let mut at = SHDR as usize;
        s.truncate(end);
        while at < s.len() {
            let (a, coll, rid) = (rd32(&s[at..]), rd32(&s[at + 4..]), rd32(&s[at + 8..]));
            let n = (a & 0xFFF_FFFF) as usize;
            let all = &s[at + RHDR..at + RHDR + n];
            let sum = if a >> 28 & OP != 0 {
                let (data, tail) = all.split_at(rd32(all) as usize);
                let (extras, stamp) = tail.split_at(tail.len() - STAMP);
                checksum(fold_1, a, coll, rid, data) ^ sum_extras(fold_1, extras) ^ sum_stamp(fold_1, stamp.try_into().unwrap())
            } else {
                checksum(fold_1, a, coll, rid, all)
            };
            s[at + 12..at + 16].copy_from_slice(&sum.to_le_bytes());
            at += rec_size(n) as usize;
        }
        std::fs::write(&seg, &s).unwrap();
        for kept in [2, 3, 4] {
            readable(&dir).unwrap();
            let mut n = 0;
            let log = open(&mut n);
            assert_eq!(n, kept, "format {format}");
            log.keep(PUT, 7, 3, &[5, 0, 0, 0, 0]).unwrap();
            log.sync();
            assert_eq!(log.tail.lock().unwrap().seq, 2, "one new segment is enough");
        }
        let mut now = std::fs::read(&seg).unwrap();
        if sys::DIRECT {
            assert!(now.len() as u64 == sys::fit(s.len() as u64) && now.drain(s.len()..).all(|b| b == 0)); // whole pages, which end in zeros
            assert_eq!(now.splice(44..48, [0; 4]).collect::<Vec<_>>(), (s.len() as u32).to_le_bytes()); // so it says where it ends
        }
        assert!(now == s, "it changed the older segment");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// No change of one byte goes unnoticed, wherever in a record it is. Up to format 1 some did.
#[test]
fn checksums_cover_everything() {
    let missed = |fold: Fold| {
        let mut missed = 0;
        for n in 0..=40 {
            let mut b: Vec<u8> = (0..12 + n + 3 + STAMP).map(|i| (i * 37 + 11) as u8).collect();
            let sum = |b: &[u8]| {
                let (data, rest) = b[12..].split_at(n);
                checksum(fold, rd32(b), rd32(&b[4..]), rd32(&b[8..]), data) ^ sum_extras(fold, &rest[..3]) ^ sum_stamp(fold, rest[3..].try_into().unwrap())
            };
            let right = sum(&b);
            for i in 0..b.len() {
                let was = b[i];
                for x in 1..=255 {
                    b[i] = was ^ x;
                    missed += (sum(&b) == right) as usize;
                }
                b[i] = was;
            }
        }
        missed
    };
    assert_eq!(missed(fold), 0);
    assert!(missed(fold_1) > 0, "then there is no need for two");
}

/// A backup shares files with the log it was made of. Whichever of the two is rolled back, the other must not notice.
#[test]
fn a_rollback_leaves_backups_alone() {
    // in the middle of the first segment, and at its very end, where nothing has to be cut
    [3, 7].into_iter().for_each(rolled_back_beside_a_backup);
}
fn rolled_back_beside_a_backup(kept: usize) {
    let root = std::env::temp_dir().join(format!("kalkidb-shared-{}", std::process::id()));
    let (here, there) = (root.join("data"), root.join("backup"));
    [&here, &there].iter().for_each(|d| std::fs::create_dir_all(d).unwrap());
    let open = |dir: &Path, cut: Option<u64>| {
        let n = std::cell::Cell::new(0);
        let log = Log::open(dir.to_str().unwrap(), cut, &mut [], |_, _, _| n.set(n.get() + 1), |_| {}).unwrap();
        log.replicate();
        log.allow(Some(1));
        (log, n.get())
    };
    let files = |dir: &Path| {
        let mut v: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "seg")).collect();
        v.sort();
        v.iter().map(|p| hash_bytes(0, &std::fs::read(p).unwrap())).collect::<Vec<_>>()
    };
    let mut data = vec![0; SEG as usize / 8];
    let n = data.len() as u32;
    data[..4].copy_from_slice(&n.to_le_bytes());
    let (log, _) = open(&here, None);
    let times: Vec<u64> = (0..20).map(|_| log.put_op(NOTE, 0, 0, &data, b'n' as u32, &[]).unwrap().ts).collect();
    let (all, copied) = log.copy_to_dir(&there, log.reading.read().unwrap(), || Ok(())).unwrap();
    assert!(copied < SEG && all > 2 * SEG, "{copied} of {all} bytes were copied");
    log.close();
    drop(log);
    // the first segment has the record, and both directories have the segment
    for (one, other) in [(&here, &there), (&there, &here)] {
        let before = files(other);
        let (log, n) = open(one, Some(times[kept - 1]));
        assert_eq!(n, kept);
        (0..3).for_each(|_| _ = log.put_op(NOTE, 0, 0, &data, b'n' as u32, &[]).unwrap());
        log.close();
        drop(log);
        assert_eq!(open(one, None).1, kept + 3);
        assert!(files(other) == before, "a rollback in {} changed {}", one.display(), other.display());
        if other == &there {
            assert_eq!(open(other, None).1, 20);
        }
    }
    std::fs::remove_dir_all(&root).unwrap();
}

/// A group of records that goes on in a second segment, of which only the beginning has reached the files.
#[test]
fn half_a_group_never_happened() {
    let dir = std::env::temp_dir().join(format!("kalkidb-half-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let open = |kept: &mut usize| Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| *kept += 1, |_| {}).unwrap();
    let data = |n: usize| {
        let mut o = vec![];
        let d = o.begin();
        o.raw(crate::types::bson::BIN, b"b", &[&(n as u32).to_le_bytes()[..], &vec![0; n + 1]].concat());
        o.end(d);
        o
    };
    let log = open(&mut 0);
    log.replicate();
    log.allow(Some(1));
    log.put_op(NOTE, 0, 0, &data(10), b'n' as u32, &[]).unwrap();
    log.sync();
    let before = log.last();
    let (large, n) = (data(SEG as usize / 64), 66);
    let mut g = log.group(n as u64 * rec_size(large.len() + 100), 1, false).unwrap();
    for i in 0..n {
        g.put(NOTE, 0, 0, &large, 0, b'n' as u32, &[], i + 1 == n);
    }
    drop(g);
    assert_eq!(log.tail.lock().unwrap().seq, 2, "the group is to reach the second segment");
    log.push();
    let second = log.path(log.tail.lock().unwrap().slot);
    drop(log);
    File::options().write(true).open(second).unwrap().set_len(SHDR).unwrap();
    let mut kept = 0;
    let log = open(&mut kept);
    // Who copies from another member asks for what comes after this.
    assert_eq!((kept, log.last().ts), (1, before.ts), "it claims a group that it does not have");
    drop(log);
    std::fs::remove_dir_all(&dir).unwrap();
}
