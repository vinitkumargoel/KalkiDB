//! Rules by which old files, old versions and unfinished uploads of a bucket go. What they mean is here, and rules/run.rs carries them out.
//!
//! They delete files, so whatever is not understood means that nothing goes: a field that this server doesn't know could be a condition
//! that keeps a file.
mod run;
pub(super) use run::Runs;

use super::{Card, Files};
use crate::base::err::*;
use crate::base::hash::hex;
use crate::types::bson::*;
use std::collections::HashSet;

/// The field in the document of the bucket.
const RULES: &str = "rules";
/// The most rules of a bucket, as in S3.
const MOST: usize = 1000;
/// The most old versions that a rule can keep, as in S3.
const MOST_KEPT: i64 = 100;
const DAY: i64 = 86_400_000;
/// 2020-01-01. No file is older than this, so one that seems to be was stored while the clock was wrong, and its age is not known.
const BEGINNING: i64 = 1_577_836_800_000;

/// Files up to this size stay where they are, unless the rule says something of sizes: each costs a request there, and programs that ask for
/// S3's rules expect it.
const SMALL: i64 = 128 << 10;

/// Files go to cheaper storage.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Move {
    /// So many days after the file was stored, or for an old version after a newer one came. Or on this day.
    pub days: Option<i64>,
    pub date: Option<i64>,
    /// So many of the newest old versions stay where they are.
    pub kept: Option<i64>,
    /// The name of the tier (tiers.rs).
    pub to: String,
}
impl Move {
    fn write(&self) -> Vec<u8> {
        doc(|o| {
            self.days.iter().for_each(|d| o.i64("days", *d));
            self.date.iter().for_each(|d| o.date("date", *d));
            self.kept.iter().for_each(|d| o.i64("kept", *d));
            o.str("to", &self.to);
        })
    }
    /// None: something of it is not understood.
    fn read(d: &[u8]) -> Option<Move> {
        let mut m = Move::default();
        for e in iter(d) {
            match e.key {
                b"days" if e.is_num() => m.days = Some(e.as_i64()?),
                b"kept" if e.is_num() => m.kept = Some(e.as_i64()?),
                b"date" if e.t == DATE => m.date = Some(e.millis()),
                b"to" => m.to = e.as_str()?.into(),
                _ => return None,
            }
        }
        Some(m)
    }
}
/// One rule: which files it is for, and what goes when.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rule {
    /// Empty: `set` gives it one.
    pub id: String,
    pub on: bool,
    /// Only keys that begin with this.
    pub prefix: String,
    /// Only files with all of these tags.
    pub tags: Vec<(String, String)>,
    /// Only files with more bytes than this, and only those with fewer.
    pub over: Option<i64>,
    pub under: Option<i64>,
    /// The file goes so many days after it was stored, or on this day, in milliseconds.
    pub days: Option<i64>,
    pub date: Option<i64>,
    /// A version goes so many days after a newer one came, but for the newest so many of the old ones.
    pub old_days: Option<i64>,
    pub old_kept: Option<i64>,
    /// An upload in parts is given up so many days after it began.
    pub parts_days: Option<i64>,
    /// The mark of a deleted file goes when no older version is left.
    pub markers: bool,
    /// The file goes to cheaper storage, and so do versions of it that are old.
    pub moves: Vec<Move>,
    pub old_moves: Vec<Move>,
}
/// The whole number of days after a time, counted as S3 does: to the midnight (UTC) that follows.
pub(super) fn after(at: i64, days: i64) -> Option<i64> {
    let day = day();
    (at >= BEGINNING).then(|| at.saturating_add(days.saturating_mul(day)).div_euclid(day).saturating_add(1).saturating_mul(day))
}
/// How long a day is: for tests, two seconds.
pub(super) fn day() -> i64 {
    if super::tend::hurries() { 2000 } else { DAY }
}
impl Rule {
    /// Is it for this file? Not asked: whether it is on.
    fn fits(&self, key: &str, size: i64, tags: &[(String, String)]) -> bool {
        key.starts_with(&self.prefix) && self.over.is_none_or(|n| size > n) && self.under.is_none_or(|n| size < n) && self.tags.iter().all(|t| tags.contains(t))
    }
    /// Is it for all files with its prefix? Then it is for marks and uploads too, which have neither size nor tags.
    fn for_all(&self) -> bool {
        self.tags.is_empty() && self.over.is_none() && self.under.is_none()
    }
    /// When a file that it is for has to go, if it does.
    fn end_of(&self, at: i64) -> Option<i64> {
        self.date.or_else(|| after(at, self.days?))
    }
    /// The fields as they stand in the document of a bucket.
    pub fn write(&self) -> Vec<u8> {
        doc(|o| {
            o.str("id", &self.id);
            o.bool("on", self.on);
            if !self.prefix.is_empty() {
                o.str("prefix", &self.prefix);
            }
            if !self.tags.is_empty() {
                o.raw(ARRAY, b"tags", &V::array(self.tags.iter().map(|(k, v)| V::array([V::str(k), V::str(v)]))).b);
            }
            let numbers = [("over", self.over), ("under", self.under), ("days", self.days), ("oldDays", self.old_days), ("oldKept", self.old_kept), ("partsDays", self.parts_days)];
            for (name, n) in numbers {
                if let Some(n) = n {
                    o.i64(name, n);
                }
            }
            if let Some(d) = self.date {
                o.date("date", d);
            }
            if self.markers {
                o.bool("markers", true);
            }
            for (name, all) in [("moves", &self.moves), ("oldMoves", &self.old_moves)] {
                if !all.is_empty() {
                    o.raw(ARRAY, name.as_bytes(), &V::array(all.iter().map(|m| V::own(DOC, m.write()))).b);
                }
            }
        })
    }
    /// Reads them. An error says which one is not understood.
    pub fn read(d: &[u8]) -> Res<Rule> {
        let mut r = Rule::default();
        let mut on = None;
        for e in iter(d) {
            let name = String::from_utf8_lossy(e.key).into_owned();
            let wrong = || fault(BAD_VALUE, format!("the field {name} of a rule is not known, or not as it should be"));
            let text = || e.as_str().map(String::from).ok_or_else(wrong);
            let number = || e.as_i64().filter(|_| e.is_num()).ok_or_else(wrong);
            let yes = || if e.t == BOOL { Ok(e.v == [1]) } else { Err(wrong()) };
            match e.key {
                b"id" => r.id = text()?,
                b"on" => on = Some(yes()?),
                b"prefix" => r.prefix = text()?,
                b"tags" => r.tags = tags_of(&e).ok_or_else(wrong)?,
                b"over" => r.over = Some(number()?),
                b"under" => r.under = Some(number()?),
                b"days" => r.days = Some(number()?),
                b"date" if e.t == DATE => r.date = Some(e.millis()),
                b"oldDays" => r.old_days = Some(number()?),
                b"oldKept" => r.old_kept = Some(number()?),
                b"partsDays" => r.parts_days = Some(number()?),
                b"markers" => r.markers = yes()?,
                b"moves" => r.moves = moves_of(&e).ok_or_else(wrong)?,
                b"oldMoves" => r.old_moves = moves_of(&e).ok_or_else(wrong)?,
                _ => return Err(wrong()),
            }
        }
        r.on = on.ok_or_else(|| fault(BAD_VALUE, "a rule doesn't say whether it is on"))?;
        Ok(r)
    }
    /// Why it can't be. These are S3's own limits.
    fn check(&self) -> Result<(), String> {
        let no = |why: &str| Err(why.to_string());
        let long = |s: &str, most: usize| s.chars().count() > most;
        if long(&self.id, 255) {
            return no("The name of a rule can have 255 letters.");
        }
        if self.prefix.len() > 1024 {
            return no("A prefix can have 1024 bytes.");
        }
        let names: HashSet<_> = self.tags.iter().map(|t| &t.0).collect();
        if names.len() < self.tags.len() || self.tags.iter().any(|(k, v)| k.is_empty() || long(k, 128) || long(v, 256)) {
            return no("A tag has a name of 1 to 128 letters, which no other tag of the rule has, and a value of up to 256.");
        }
        let days = [self.days, self.old_days, self.parts_days];
        if days.iter().flatten().any(|d| !(1..=i32::MAX as i64).contains(d)) {
            return no("A number of days has to be 1 or more.");
        }
        if self.over.is_some_and(|n| n < 0) || self.under.is_some_and(|n| n < 1) || matches!((self.over, self.under), (Some(o), Some(u)) if u - 1 <= o) {
            return no("No file can have such a size.");
        }
        if self.date.is_some_and(|d| d % DAY != 0) {
            return no("A date has to be midnight in UTC.");
        }
        if self.days.is_some() as u8 + self.date.is_some() as u8 + self.markers as u8 > 1 {
            return no("A rule has a number of days, a date, or marks of deleted files, and only one of them.");
        }
        if self.old_kept.is_some_and(|n| !(1..=MOST_KEPT).contains(&n)) || self.old_kept.is_some() && self.old_days.is_none() {
            return no("A rule can keep 1 to 100 old versions, and has to say after how many days the others go.");
        }
        if !self.for_all() && (self.markers || self.parts_days.is_some()) {
            return no("Marks of deleted files and unfinished uploads have no tags and no size, so a rule for them can't ask for these.");
        }
        if self.date.is_none() && days.iter().all(Option::is_none) && !self.markers && self.moves.is_empty() && self.old_moves.is_empty() {
            return no("The rule doesn't say what should go.");
        }
        self.check_moves()
    }
    fn check_moves(&self) -> Result<(), String> {
        let no = |why: &str| Err(why.to_string());
        for all in [&self.moves, &self.old_moves] {
            let to: HashSet<_> = all.iter().map(|m| &m.to).collect();
            if to.len() < all.len() || to.contains(&String::new()) {
                return no("A rule moves files to a tier that it names, and to each only once.");
            }
        }
        for m in &self.moves {
            if m.days.is_some() == m.date.is_some() || m.kept.is_some() || m.days.is_some_and(|d| !(0..=i32::MAX as i64).contains(&d)) || m.date.is_some_and(|d| d % DAY != 0) {
                return no("Files move after a number of days, 0 or more, or on a date, which is midnight in UTC.");
            }
        }
        if self.old_moves.iter().any(|m| m.date.is_some() || m.days.is_none_or(|d| !(1..=i32::MAX as i64).contains(&d)) || m.kept.is_some_and(|n| !(1..=MOST_KEPT).contains(&n))) {
            return no("Old versions move after a number of days, 1 or more, and 1 to 100 of them can stay.");
        }
        let (days, dates) = (self.moves.iter().filter_map(|m| m.days).max(), self.moves.iter().filter_map(|m| m.date).max());
        if (days.is_some() || self.days.is_some()) && (dates.is_some() || self.date.is_some()) && !self.moves.is_empty() {
            return no("A rule has numbers of days or dates, and not both.");
        }
        let late = |go: Option<i64>, moved: Option<i64>| go.zip(moved).is_some_and(|(g, m)| g <= m);
        if late(self.days, days) || late(self.date, dates) || late(self.old_days, self.old_moves.iter().filter_map(|m| m.days).max()) {
            return no("Files have to be deleted later than they are moved.");
        }
        Ok(())
    }
    /// Does it move files of this size?
    fn moves_size(&self, size: i64) -> bool {
        size > 0 && (size >= SMALL || self.over.is_some() || self.under.is_some())
    }
}
fn moves_of(e: &El) -> Option<Vec<Move>> {
    if e.t == ARRAY { e.items().map(|m| if m.t == DOC { Move::read(m.v) } else { None }).collect() } else { None }
}
/// Where a file should be by now, if a rule moves it: of the moves that are due the last one.
pub(super) fn place_of<'r>(rules: &'r [Rule], card: &Card, now: i64) -> Option<&'r str> {
    let size = card.size as i64;
    let mine = rules.iter().filter(|r| r.on && r.moves_size(size) && r.fits(&card.key, size, &card.tags));
    let due = mine.flat_map(|r| &r.moves).filter_map(|m| Some((m.date.or_else(|| after(card.at, m.days?))?, &m.to[..])));
    due.filter(|d| d.0 <= now).max_by_key(|d| d.0).map(|d| d.1)
}
/// The same for the versions of one key, by their places in the list: all of them, the newest first, as in run.rs.
pub(super) fn places_of_old<'r>(rules: &'r [Rule], all: &[Card], now: i64) -> Vec<(usize, &'r str)> {
    let (mut o, mut newer) = (vec![], 0);
    for (i, pair) in all.windows(2).enumerate() {
        let (v, since, size) = (&pair[1], pair[0].at.max(pair[1].at), pair[1].size as i64);
        if v.gone {
            continue;
        }
        let mine = rules.iter().filter(|r| r.on && r.moves_size(size) && r.fits(&v.key, size, &v.tags));
        let due = mine.flat_map(|r| &r.old_moves).filter(|m| newer >= m.kept.unwrap_or(0)).filter_map(|m| Some((after(since, m.days?)?, &m.to[..])));
        o.extend(due.filter(|d| d.0 <= now).max_by_key(|d| d.0).map(|d| (i + 1, d.1)));
        newer += 1;
    }
    o
}
/// The tiers that these rules move files to.
pub fn tiers_of(rules: &[Rule]) -> impl Iterator<Item = &str> {
    rules.iter().flat_map(|r| r.moves.iter().chain(&r.old_moves)).map(|m| &m.to[..])
}
/// Pairs of names and values. None: it is something else.
fn tags_of(e: &El) -> Option<Vec<(String, String)>> {
    let pair = |p: El| {
        let all: Vec<_> = p.items().map(|x| x.as_str().map(String::from)).collect::<Option<_>>()?;
        <[String; 2]>::try_from(all).ok().filter(|_| p.t == ARRAY).map(|[k, v]| (k, v))
    };
    if e.t == ARRAY { e.items().map(pair).collect() } else { None }
}
/// Why a bucket can't have these rules, for the person who wants them.
pub fn check(rules: &[Rule]) -> Result<(), String> {
    if rules.is_empty() || rules.len() > MOST {
        return Err("There have to be 1 to 1000 rules.".into());
    }
    let mut ids = HashSet::new();
    if let Some(r) = rules.iter().find(|r| !r.id.is_empty() && !ids.insert(&r.id)) {
        return Err(format!("Two rules have the name {}.", r.id));
    }
    rules.iter().try_for_each(Rule::check)
}
/// The rules in the document of a bucket. An error: one can't be read, and then none holds.
pub fn of(bucket: &[u8]) -> Res<Vec<Rule>> {
    match get(bucket, RULES.as_bytes()) {
        None => Ok(vec![]),
        Some(l) if l.t == ARRAY => {
            let all = l.items().map(|r| if r.t == DOC { Rule::read(r.v) } else { bad("a rule is no document") }).collect::<Res<Vec<_>>>()?;
            if !all.is_empty() {
                check(&all).map_err(|why| fault(BAD_VALUE, why))?;
            }
            Ok(all)
        }
        Some(_) => bad("they are no list"),
    }
}
/// Gives a bucket these rules in the place of those it had. None: it has none any more. False: there is no such bucket. An error with
/// BAD_VALUE says why they can't be, as `check` does.
pub fn set(files: &mut Files, bucket: &str, to: Option<Vec<Rule>>) -> Res<bool> {
    let new = match to {
        Some(mut all) => {
            check(&all).map_err(|why| fault(BAD_VALUE, why))?;
            let there = super::tiers::all(&files.srv)?;
            if let Some(t) = tiers_of(&all).find(|t| there.iter().all(|x| x.name != *t)) {
                return bad(format!("There is no cheaper storage {t}. An administrator has to add it first."));
            }
            all.iter_mut().filter(|r| r.id.is_empty()).for_each(|r| r.id = hex(&new_oid()));
            Some(V::array(all.iter().map(|r| V::own(DOC, r.write()))))
        }
        None => None,
    };
    files.set_bucket(bucket, RULES, new)
}
/// When this file goes, and the name of the rule by which it does. If several say so, the first to do it.
pub fn end_of<'r>(rules: &'r [Rule], card: &Card) -> Option<(i64, &'r str)> {
    let mine = rules.iter().filter(|r| r.on && r.fits(&card.key, card.size as i64, &card.tags));
    mine.filter_map(|r| Some((r.end_of(card.at)?, &r.id[..]))).min_by_key(|e| e.0)
}
/// Does a rule of this bucket say when an upload of this key is given up? Also if that can't be told. Then the usual time doesn't hold.
pub(super) fn rules_upload(files: &mut Files, bucket: &str, key: &str) -> Res<bool> {
    let Some(b) = files.bucket(bucket)? else { return Ok(false) };
    Ok(of(&b).map_or(true, |all| all.iter().any(|r| r.on && r.parts_days.is_some() && key.starts_with(&r.prefix))))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rule() -> Rule {
        Rule { id: "a".into(), on: true, days: Some(1), ..Rule::default() }
    }
    fn card(at: i64) -> Card {
        Card { key: "logs/a".into(), size: 10, tags: vec![("a".into(), "1".into()), ("b".into(), "2".into())], at, ..Card::default() }
    }
    fn to(days: Option<i64>, date: Option<i64>, to: &str) -> Move {
        Move { days, date, kept: None, to: to.into() }
    }
    #[test]
    fn where_files_belong() {
        let big = |at| Card { size: 1 << 20, ..card(at) };
        let r = Rule { days: None, moves: vec![to(Some(5), None, "B"), to(Some(1), None, "A")], old_moves: vec![Move { kept: Some(1), ..to(Some(1), None, "A") }], ..rule() };
        let all = [r.clone()];
        let at = |days: i64| place_of(&all, &big(NOON), 20_000 * DAY + days * DAY);
        assert_eq!((at(1), at(2), at(5), at(6), at(60)), (None, Some("A"), Some("A"), Some("B"), Some("B")));
        assert_eq!(place_of(&all, &card(NOON), i64::MAX), None); // too small
        assert_eq!(place_of(&[Rule { over: Some(0), ..r.clone() }], &card(NOON), i64::MAX), Some("B"));
        assert_eq!(place_of(&[Rule { on: false, ..r.clone() }], &big(NOON), i64::MAX), None);
        let versions = [big(NOON + 3), Card { gone: true, size: 0, ..card(NOON + 2) }, big(NOON + 1), big(NOON)];
        assert_eq!(places_of_old(&all, &versions, i64::MAX), [(3, "A")]);
        assert!(places_of_old(&all, &versions, NOON).is_empty());
        let no = |f: &dyn Fn(&mut Rule)| {
            let mut r = r.clone();
            f(&mut r);
            assert!(r.check().is_err(), "{r:?}");
        };
        no(&|r| r.days = Some(5));
        no(&|r| r.date = Some(DAY));
        no(&|r| r.old_days = Some(1));
        no(&|r| r.moves[0].to = "A".into());
        no(&|r| r.moves[0].to = String::new());
        no(&|r| r.moves[0].days = None);
        no(&|r| r.moves[0].kept = Some(1));
        no(&|r| r.old_moves[0].days = Some(0));
        assert!(Move::read(&doc(|o| o.str("tier", "A"))).is_none());
    }
    const NOON: i64 = 20_000 * DAY + DAY / 2;
    #[test]
    fn a_rule_comes_back() {
        let all = [
            rule(),
            Rule { prefix: "é/".into(), tags: vec![("k".into(), "".into())], over: Some(1), under: Some(1 << 40), old_days: Some(3), old_kept: Some(2), ..rule() },
            Rule { days: None, date: Some(DAY), parts_days: Some(7), on: false, ..rule() },
            Rule { days: None, markers: true, ..rule() },
            Rule { days: Some(9), moves: vec![to(Some(0), None, "A"), to(Some(8), None, "B")], old_moves: vec![Move { kept: Some(2), ..to(Some(1), None, "A") }], ..rule() },
            Rule { days: None, moves: vec![to(None, Some(DAY), "A")], ..rule() },
        ];
        for r in all {
            assert_eq!(Rule::read(&r.write()).unwrap(), r);
            assert_eq!(r.check(), Ok(()));
        }
    }
    #[test]
    fn what_is_not_understood_stops_all() {
        let with = |f: &dyn Fn(&mut Vec<u8>)| {
            let r = rule().write();
            Rule::read(&doc(|o| {
                iter(&r).for_each(|e| o.el(&e));
                f(o);
            }))
        };
        assert!(with(&|_| {}).is_ok());
        assert!(with(&|o| o.str("suffix", ".txt")).is_err());
        assert!(with(&|o| o.str("prefix2", "")).is_err());
        assert!(with(&|o| o.i32("prefix", 1)).is_err());
        assert!(with(&|o| o.str("oldDays", "1")).is_err());
        assert!(with(&|o| o.i64("date", 0)).is_err());
        assert!(with(&|o| o.raw(ARRAY, b"tags", &V::array([V::str("a")]).b)).is_err());
        assert!(Rule::read(&doc(|o| o.i32("days", 1))).is_err());
        let bucket = |rules: V| doc(|o| o.raw(rules.t, b"rules", &rules.b));
        let good = || V::own(DOC, rule().write());
        assert_eq!(of(&bucket(V::array([good()]))).unwrap(), [rule()]);
        assert!(of(EMPTY).unwrap().is_empty());
        assert!(of(&bucket(V::array([good(), V::i32(1)]))).is_err() && of(&bucket(good())).is_err() && of(&bucket(V::array([good(), good()]))).is_err());
    }
    #[test]
    fn what_cannot_be() {
        let no = |f: &dyn Fn(&mut Rule)| {
            let mut r = rule();
            f(&mut r);
            assert!(r.check().is_err(), "{r:?}");
        };
        no(&|r| r.days = Some(0));
        no(&|r| r.days = None);
        no(&|r| r.date = Some(DAY));
        no(&|r| r.markers = true);
        no(&|r| (r.days, r.date) = (None, Some(DAY + 1)));
        no(&|r| r.old_kept = Some(1));
        no(&|r| (r.old_days, r.old_kept) = (Some(1), Some(101)));
        no(&|r| (r.parts_days, r.over) = (Some(1), Some(1)));
        no(&|r| (r.over, r.under) = (Some(5), Some(6)));
        no(&|r| r.tags = vec![("a".into(), "1".into()), ("a".into(), "2".into())]);
        assert!(check(&[]).is_err() && check(&[rule(), rule()]).is_err() && check(&vec![Rule { id: "".into(), ..rule() }; 1001]).is_err());
        assert!(check(&vec![Rule { id: "".into(), ..rule() }; 2]).is_ok());
    }
    #[test]
    fn days_end_at_midnight() {
        assert_eq!(after(NOON, 1), Some(20_002 * DAY));
        assert_eq!(after(20_000 * DAY, 1), Some(20_002 * DAY));
        assert_eq!(after(20_000 * DAY - 1, 1), Some(20_001 * DAY));
        // stored while the clock was wrong
        assert_eq!((after(0, 1), after(-5, 1), after(BEGINNING - 1, 1)), (None, None, None));
        assert!(after(i64::MAX, 1).unwrap() > i64::MAX - 2 * DAY);
    }
    #[test]
    fn who_goes_when() {
        let end = |r: Rule| end_of(&[r], &card(NOON)).map(|e| e.0);
        assert_eq!(end(rule()), Some(20_002 * DAY));
        assert_eq!(end(Rule { on: false, ..rule() }), None);
        assert_eq!(end(Rule { prefix: "logs/".into(), over: Some(9), under: Some(11), tags: vec![("b".into(), "2".into())], ..rule() }), Some(20_002 * DAY));
        assert_eq!(end(Rule { prefix: "log/".into(), ..rule() }), None);
        assert_eq!(end(Rule { over: Some(10), ..rule() }), None);
        assert_eq!(end(Rule { under: Some(10), ..rule() }), None);
        assert_eq!(end(Rule { tags: vec![("b".into(), "1".into())], ..rule() }), None);
        assert_eq!(end(Rule { tags: vec![("b".into(), "2".into()), ("c".into(), "".into())], ..rule() }), None);
        assert_eq!(end(Rule { days: None, old_days: Some(1), ..rule() }), None);
        let (late, soon) = (Rule { days: Some(9), ..rule() }, Rule { id: "soon".into(), days: None, date: Some(DAY), ..rule() });
        assert_eq!(end_of(&[late, soon], &card(NOON)), Some((DAY, "soon")));
    }
}
