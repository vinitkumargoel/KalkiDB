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
}
/// The whole number of days after a time, counted as S3 does: to the midnight (UTC) that follows.
fn after(at: i64, days: i64) -> Option<i64> {
    let day = day();
    (at >= BEGINNING).then(|| at.saturating_add(days.saturating_mul(day)).div_euclid(day).saturating_add(1).saturating_mul(day))
}
/// How long a day is: for tests, two seconds.
fn day() -> i64 {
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
        if self.date.is_none() && days.iter().all(Option::is_none) && !self.markers {
            return no("The rule doesn't say what should go.");
        }
        Ok(())
    }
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
    const NOON: i64 = 20_000 * DAY + DAY / 2;
    #[test]
    fn a_rule_comes_back() {
        let all = [
            rule(),
            Rule {
                prefix: "é/".into(),
                tags: vec![("k".into(), "".into())],
                over: Some(1),
                under: Some(1 << 40),
                old_days: Some(3),
                old_kept: Some(2),
                ..rule()
            },
            Rule { days: None, date: Some(DAY), parts_days: Some(7), on: false, ..rule() },
            Rule { days: None, markers: true, ..rule() },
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
