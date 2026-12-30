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
    a.vault.put(&Range::name(id, from, to), &mut &vec![id as u8; (to - from) as usize][..]).unwrap();
}
fn stretch(a: &Archive, n: u64, began: u64, ids: &[u64]) {
    let s = Stretch { name: Stretch::name("l", n, &at(began)), n, began: at(began) };
    s.put(a, "x", &ids.iter().copied().collect()).unwrap();
}
fn full(a: &Archive, end: u64, list: &[(u64, u64)]) -> Full {
    let f = Full { name: Full::name("l", end as i64, &at(end)), wall: end as i64, end: at(end) };
    a.vault.put_doc(&f.name, &doc(|o| Piece::write(o, &[save_list(a, &list.iter().copied().collect()).unwrap()]))).unwrap();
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
    a.vault.place.delete(&Range::name(1, 101, 120)).unwrap();
    a.vault.place.delete(&Range::name(1, 70, 100)).unwrap();
    assert!(needed(&a, "l", &f).is_err());
    // a range that is not as long as it says
    a.vault.put(&Range::name(1, 70, 100), &mut &[1; 29][..]).unwrap();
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
