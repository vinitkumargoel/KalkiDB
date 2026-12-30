use super::super::volume::{HEADER, PIECE, SIZE};
use super::*;
use crate::base::chance::random_u64;
use crate::base::sys::FileExt;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::time::{Duration, Instant};

/// Content that says itself whose it is.
fn content(seed: u64, n: usize) -> Vec<u8> {
    (0..n as u64).map(|i| (seed.wrapping_mul(i / 8 + 1) >> (i % 8 * 8)) as u8).collect()
}
fn files(b: &Blobs) -> usize {
    std::fs::read_dir(b.dir()).map_or(0, |d| d.count())
}
fn tidy(b: &Blobs) {
    while b.tidy().unwrap() {}
}
/// So many volumes full of blobs of half a piece, as (id, seed).
fn fill(b: &Arc<Blobs>, volumes: u64) -> Vec<(Id, u64)> {
    (0..volumes * SIZE / (PIECE as u64 / 2 + 40)).map(|i| (put(b, &content(i, PIECE / 2)), i)).collect()
}
#[test]
fn an_empty_volume_goes_at_once() {
    let d = Dir::new("empty");
    let b = Blobs::open(&d.0).unwrap();
    let big = put(&b, &content(1, 2 * SIZE as usize));
    let small = put(&b, b"small");
    assert_eq!(files(&b), 3);
    let mut reader = b.read(&big, 0, 2 * SIZE).unwrap();
    b.remove(&[big]);
    assert_eq!(files(&b), 1);
    if cfg!(unix) {
        let mut o = vec![];
        reader.read_to_end(&mut o).unwrap();
        assert!(o == content(1, 2 * SIZE as usize), "a reader goes on to the end");
    }
    // a little one stays until the next look
    b.remove(&[small]);
    b.tidy().unwrap();
    assert_eq!((files(&b), b.usage().used), (0, 0));
    let again = put(&b, b"again");
    drop(b);
    assert_eq!(all(&Blobs::open(&d.0).unwrap(), &again), b"again");
}
#[test]
fn an_upload_on_its_way_keeps_its_volumes() {
    let d = Dir::new("way");
    let b = Blobs::open(&d.0).unwrap();
    let whole = content(3, 2 * SIZE as usize + 5);
    let (mut w, mut given_up) = (b.begin(), b.begin());
    for c in whole.chunks(PIECE) {
        w.add(c).unwrap();
        given_up.add(c).unwrap();
        let other = put(&b, &content(4, PIECE));
        b.remove(&[other]);
        b.keep(&|_| false, u32::MAX);
        tidy(&b);
    }
    let before = files(&b);
    drop(given_up);
    let id = w.finish().unwrap().0;
    assert!(all(&b, &id) == whole);
    tidy(&b);
    assert!(all(&b, &id) == whole && files(&b) < before, "{before}");
    assert!(all(&Blobs::open(&d.0).unwrap(), &id) == whole);
}
#[test]
fn volumes_that_are_mostly_dead_are_written_anew() {
    let d = Dir::new("half");
    let b = Blobs::open(&d.0).unwrap();
    let mut all_of = fill(&b, 4);
    let before = b.usage();
    assert!(!b.tidy().unwrap(), "nothing to win");
    let gone: Vec<Id> = all_of.iter().enumerate().filter(|(i, _)| i % 4 != 0).map(|(_, x)| x.0).collect();
    all_of.retain(|x| !gone.contains(&x.0));
    b.remove(&gone);
    assert_eq!(b.usage().volumes, before.volumes);
    let (id, seed) = all_of[1];
    let mut reader = b.read(&id, 0, PIECE as u64 / 2).unwrap();
    // with the counts of a start, too
    let mut b = Some(b);
    for _ in 0..2 {
        let b = b.take().unwrap_or_else(|| Blobs::open(&d.0).unwrap());
        b.remove(&gone);
        tidy(&b);
        let now = b.usage();
        assert!(now.used < before.used / 2, "{before:?} {now:?}");
        all_of.iter().for_each(|(id, seed)| assert!(all(&b, id) == content(*seed, PIECE / 2)));
    }
    let mut o = vec![];
    reader.read_to_end(&mut o).unwrap();
    assert!(o == content(seed, PIECE / 2));
}
#[test]
fn a_crash_leaves_one_or_both() {
    let d = Dir::new("both");
    let b = Blobs::open(&d.0).unwrap();
    let all_of = fill(&b, 2);
    let first = b.volumes().unwrap()[0].path.clone();
    let old = std::fs::read(&first).unwrap();
    let (gone, stay) = all_of.split_at(all_of.len() / 3);
    b.remove(&gone.iter().map(|x| x.0).collect::<Vec<_>>());
    tidy(&b);
    assert!(!first.exists());
    drop(b);
    // as if the old volume had not gone yet
    std::fs::write(&first, old).unwrap();
    let b = Blobs::open(&d.0).unwrap();
    stay.iter().for_each(|(id, seed)| assert!(all(&b, id) == content(*seed, PIECE / 2)));
    let needed: std::collections::HashSet<Id> = stay.iter().map(|x| x.0).collect();
    b.keep(&|id| needed.contains(id), u32::MAX);
    tidy(&b);
    assert!(!first.exists());
    stay.iter().for_each(|(id, seed)| assert!(all(&b, id) == content(*seed, PIECE / 2)));
}
#[test]
fn a_backup_gets_what_was_deleted_too() {
    let d = Dir::new("hold");
    let b = Blobs::open(&d.0).unwrap();
    let all_of = fill(&b, 2);
    b.hold(Some(HashMap::new()));
    let there = b.volumes().unwrap();
    b.remove(&all_of.iter().map(|x| x.0).collect::<Vec<_>>());
    tidy(&b);
    assert_eq!(files(&b), there.len());
    // one is saved whole, of the next one a byte is missing, and the backup ends
    let mut saved: HashMap<u64, u64> = there.iter().map(|v| (v.id, v.bytes)).collect();
    *saved.get_mut(&there[1].id).unwrap() -= 1;
    b.hold(Some(saved));
    tidy(&b);
    assert!(!there[0].path.exists() && there[1].path.exists() && files(&b) == 1);
    b.hold(None);
    tidy(&b);
    assert_eq!(files(&b), 0);
}
#[test]
fn what_is_damaged_stays() {
    let d = Dir::new("damaged");
    let b = Blobs::open(&d.0).unwrap();
    let all_of = fill(&b, 2);
    let first = b.volumes().unwrap()[0].path.clone();
    // most of the first volume goes, whatever its size, and one that stays is damaged
    let gone = all_of.len() / 3;
    let hurt = gone / 2;
    let off = HEADER + hurt as u64 * crate::storage::blobs::volume::record_size(PIECE / 2) + 100;
    std::fs::File::options().write(true).open(&first).unwrap().write_all_at(&[1, 2, 3], off).unwrap();
    b.remove(&all_of[..hurt].iter().chain(&all_of[hurt + 1..gone]).map(|x| x.0).collect::<Vec<_>>());
    tidy(&b);
    assert!(first.exists(), "someone may still get something out of it");
    all_of[gone..].iter().for_each(|(id, seed)| assert!(all(&b, id) == content(*seed, PIECE / 2)));
    assert!(b.read(&all_of[hurt].0, 0, 1).unwrap().read(&mut [0]).is_err());
    b.remove(&[all_of[hurt].0]);
    assert!(!first.exists());
}
#[test]
fn a_late_blob_is_not_taken_for_an_old_one() {
    let d = Dir::new("late");
    let b = Blobs::open(&d.0).unwrap();
    let now = (crate::base::clock::now_ms() / 1000) as u32;
    // begun long ago, by another member or a slow sender, and just done: its card is still to come
    let mut old = [9; 12];
    old[..4].copy_from_slice(&(now - 50_000).to_be_bytes());
    let mut w = b.begin_as(old);
    w.add(b"late").unwrap();
    w.finish().unwrap();
    assert_eq!(b.keep(&|_| false, now - 3600).dropped, 0);
    assert_eq!(all(&b, &old), b"late");
    // a second one with this id takes its place, and both are counted right
    let mut w = b.begin_as(old);
    w.add(b"late").unwrap();
    w.finish().unwrap();
    assert_eq!(all(&b, &old), b"late");
    drop(b);
    // nobody waits for it after a restart
    let b = Blobs::open(&d.0).unwrap();
    assert_eq!(b.keep(&|_| false, now - 3600).dropped, 1);
    b.tidy().unwrap();
    assert_eq!(files(&b), 0);
}
/// Uploads, deletes and readers at once, while the cleaning never rests.
#[test]
fn nothing_is_lost_while_it_cleans() {
    let d = Dir::new("busy");
    let b = Blobs::open(&d.0).unwrap();
    let over = AtomicBool::new(false);
    let end = Instant::now() + Duration::from_secs(4);
    let have: Vec<(Id, u64, usize)> = std::thread::scope(|s| {
        let cleaner = s.spawn(|| {
            while !over.load(Acquire) {
                b.tidy().unwrap();
            }
        });
        let writer = || {
            let mut have: HashMap<Id, (u64, usize)> = HashMap::new();
            while Instant::now() < end {
                let (seed, n) = (random_u64(), random_u64() as usize % [100, PIECE, 5 * PIECE, SIZE as usize][random_u64() as usize % 4]);
                have.insert(put(&b, &content(seed, n)), (seed, n));
                let (id, (seed, n)) = have.iter().nth(random_u64() as usize % have.len()).map(|x| (*x.0, *x.1)).unwrap();
                assert!(all(&b, &id) == content(seed, n));
                if have.len() > 25 {
                    have.remove(&id);
                    b.remove(&[id]);
                }
            }
            have.into_iter().map(|(id, (seed, n))| (id, seed, n)).collect::<Vec<_>>()
        };
        let all: Vec<_> = [(); 4].map(|()| s.spawn(writer)).into_iter().flat_map(|t| t.join().unwrap()).collect();
        over.store(true, Release);
        cleaner.join().unwrap();
        all
    });
    tidy(&b);
    let u = b.usage();
    assert!(u.used <= 2 * u.live + 2 * SIZE, "{u:?}");
    let live = b.known(|k| {
        let sizes = k.blobs.values().map(|b| b.spots.iter().map(|s| super::super::volume::record_size(s.stored as usize)).sum::<u64>()).sum::<u64>();
        (sizes, k.counted())
    });
    assert_eq!(live.1, (live.0, 0), "the counts are right in the end");
    for b in [b, Blobs::open(&d.0).unwrap()] {
        have.iter().for_each(|(id, seed, n)| assert!(all(&b, id) == content(*seed, *n)));
    }
}
