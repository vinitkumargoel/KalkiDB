use super::*;

struct Dir(std::path::PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn archive() -> (Dir, Archive) {
    let d = Dir(std::env::temp_dir().join(format!("kalki-volumes-{}", crate::base::hash::hex(&random_bytes::<8>()))));
    std::fs::create_dir(&d.0).unwrap();
    let a = Archive::begin(d.0.to_str().unwrap(), None).unwrap();
    a.vault.put_doc("lines/l/about", &doc(|_| {})).unwrap();
    (d, a)
}
fn at(ts: u64) -> Stamp {
    Stamp { ts, wall: 0, term: 1, flags: 0 }
}
fn range(a: &Archive, id: u64, from: u64, to: u64) {
    a.vault.put(&Range::name(ALL, id, from, to), &mut &vec![id as u8; (to - from) as usize][..]).unwrap();
}
fn stretch(a: &Archive, n: u64, began: u64, ids: &[u64]) {
    let s = Stretch { name: Stretch::name("l", n, &at(began)), n, began: at(began) };
    s.put(a, "x", &ids.iter().copied().collect()).unwrap();
}
fn full(a: &Archive, end: u64, list: &[(u64, u64)]) -> Full {
    let f = Full { name: Full::name("l", end as i64, &at(end)), wall: end as i64, end: at(end) };
    a.vault.put_doc(&f.name, &doc(|o| Piece::write(o, &[save_list(a, "x", &list.iter().copied().collect()).unwrap()]))).unwrap();
    f
}
fn ids(a: &Archive, f: &Full) -> io::Result<Vec<u64>> {
    Ok(needed(a, "l", f)?.iter().map(|s| s.0).collect())
}

#[test]
fn ranges_are_joined() {
    let (_d, a) = archive();
    range(&a, 1, 0, 70);
    range(&a, 1, 70, 100);
    let f = full(&a, 10, &[(1, 90)]);
    stretch(&a, 1, 0, &[1]);
    let v = needed(&a, "l", &f).unwrap();
    let mut b = vec![];
    Joined::new(&a, &v[0].1).read_to_end(&mut b).unwrap();
    assert!(v[0].1.end() == 100 && b == vec![1; 100]);
    // a gap, or too little, is no backup
    range(&a, 1, 101, 120);
    assert!(needed(&a, "l", &f).is_err());
    a.vault.place.delete(&Range::name(ALL, 1, 101, 120)).unwrap();
    a.vault.place.delete(&Range::name(ALL, 1, 70, 100)).unwrap();
    assert!(needed(&a, "l", &f).is_err());
    // a range that is not as long as it says
    a.vault.put(&Range::name(ALL, 1, 70, 100), &mut &[1; 29][..]).unwrap();
    let v = needed(&a, "l", &f).unwrap();
    assert!(Joined::new(&a, &v[0].1).read_to_end(&mut vec![]).is_err());
}
#[test]
fn what_a_full_backup_needs() {
    let (_d, a) = archive();
    // one member writes, and another one with older volumes goes on
    (1..=9).for_each(|id| range(&a, id * 10, 0, 100));
    let old = full(&a, 50, &[(30, 100), (50, 100)]);
    let new = full(&a, 90, &[(20, 100), (60, 100)]);
    stretch(&a, 1, 0, &[10, 30, 50, 70]);
    stretch(&a, 2, 80, &[20, 40, 60, 80]);
    // 10 went before the full backup was made. 70 came after it, and all of the other member's
    assert_eq!(ids(&a, &old).unwrap(), [20, 30, 40, 50, 60, 70, 80]);
    // the first member is over, and 40 went before this one
    assert_eq!(ids(&a, &new).unwrap(), [20, 60, 80]);
    // written down, but nothing has come yet
    stretch(&a, 3, 95, &[99]);
    assert_eq!(ids(&a, &new).unwrap(), [20, 60, 80]);
}
#[test]
fn older_volumes_that_are_named_later() {
    let (_d, a) = archive();
    (1..=9).for_each(|id| range(&a, id * 10, 0, 100));
    let f = full(&a, 50, &[(30, 100), (60, 100)]);
    // the member that made it finds 20 there: it has to be in a stretch that begins later
    stretch(&a, 1, 0, &[20, 30, 60]);
    assert_eq!(ids(&a, &f).unwrap(), [30, 60]);
    stretch(&a, 2, 50, &[20, 60, 70]);
    assert_eq!(ids(&a, &f).unwrap(), [20, 30, 60, 70]);
    // another member has begun before the end of a full backup that it doesn't know of
    let s = Stretch { name: Stretch::name("l", 3, &at(55)), n: 3, began: at(55) };
    s.put(&a, "y", &BTreeSet::from([10, 80])).unwrap();
    let f = full(&a, 57, &[(60, 100)]);
    assert_eq!(ids(&a, &f).unwrap(), [10, 60, 80]);
}
#[test]
fn lists_of_blobs() {
    use crate::storage::blobs::Piece;
    let (_d, a) = archive();
    let a = Arc::new(a);
    let piece = |n: u8, at: u64| Piece { id: [n; 12], n: 0, last: true, len: 24, stored: 24, at };
    let all: Vec<Piece> = (0..6).map(|n| piece(n, 64 + n as u64 * 64)).collect();
    range(&a, 7, 0, 64 * 5);
    let mut l: Vec<Range> = [&all[..2], &all[2..4], &all[4..]].iter().map(|p| index::save(&a, 7, p).unwrap().unwrap()).collect();
    let load = |a: &Arc<Archive>| {
        let there = all_of(a);
        let x = index::Index::load(a, &there, &lists(a).unwrap()).unwrap();
        all.iter().filter(|p| x.find(p) == Some(7)).count()
    };
    // the last list tells of more than there is
    assert_eq!(load(&a), 4);
    range(&a, 7, 64 * 5, 64 * 7);
    assert_eq!(load(&a), 6);
    // another length is another record
    let x = index::Index::load(&a, &all_of(&a), &lists(&a).unwrap()).unwrap();
    assert!(x.find(&Piece { len: 25, ..all[0] }).is_none() && x.find(&Piece { last: false, ..all[0] }).is_none());
    index::join(&a, 7, &mut l).unwrap();
    assert!(lists(&a).unwrap()[&7].len() == 1 && load(&a) == 6);
    // what verify sees
    let told = &lists(&a).unwrap()[&7];
    assert!(wrong_list(&a, told, 64 * 7, &all).unwrap().is_none() && wrong_list(&a, told, 64 * 7, &all[1..]).unwrap().is_some());
    // it goes with its volume
    full(&a, 90, &[(8, 0)]);
    trim(&a).unwrap();
    assert!(lists(&a).unwrap().is_empty() && super::all(&a).unwrap().is_empty());
}
fn all_of(a: &Archive) -> BTreeMap<u64, Saved> {
    all(a).unwrap().into_iter().map(|(id, ranges)| (id, Saved { ranges })).collect()
}
#[test]
fn what_nobody_needs_goes() {
    let (_d, a) = archive();
    let left = |a: &Archive| all(a).unwrap().into_keys().collect::<Vec<_>>();
    (1..=9).for_each(|id| range(&a, id * 10, 0, 100));
    let old = full(&a, 50, &[(30, 100), (50, 100)]);
    full(&a, 90, &[(20, 100), (60, 100)]);
    stretch(&a, 1, 0, &[10, 30, 50, 70]);
    stretch(&a, 2, 80, &[20, 40, 60, 80]);
    // nobody has written down 90, and 10 is older than what the first one needs
    trim(&a).unwrap();
    assert_eq!(left(&a), [20, 30, 40, 50, 60, 70, 80]);
    assert_eq!(Stretch::all(&a, "l").unwrap().len(), 2);
    // a line that has only begun, and one with a full backup of its own, keep theirs
    a.vault.put_doc("lines/m/about", &doc(|_| {})).unwrap();
    let s = Stretch { name: Stretch::name("m", 1, &at(1)), n: 1, began: at(1) };
    s.put(&a, "y", &BTreeSet::from([70])).unwrap();
    a.vault.place.delete(&old.name).unwrap();
    trim(&a).unwrap();
    assert_eq!(left(&a), [20, 60, 70, 80]);
    assert_eq!(Stretch::all(&a, "l").unwrap().len(), 1);
}
