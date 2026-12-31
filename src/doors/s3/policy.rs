//! Policies in the words of S3: a JSON text with Statements that each allow or deny some actions on some files, under conditions. Here they
//! are read and asked. Whose they are, and what else counts beside them, says allow.rs.
//!
//! Whoever writes a policy believes that all of it counts. So a word that we don't know, or that could never come true, is refused when the
//! policy is saved, and never passed over.
use super::allow::{Act, Facts, Kind};
use super::dates::from_iso;
use super::public::{colons, names, texts};
use crate::base::clock::now_ms;
use crate::commands::auth;
use crate::types::bson::*;
use crate::types::json_text;
use std::cmp::Ordering;

/// The bytes of the longest one, as for a bucket.
pub const LONGEST: usize = crate::doors::files::public::LONGEST;
const ARN: &str = "arn:aws:s3:::";
const MOST_PARTS: usize = 200;

#[derive(Debug, PartialEq, Default)]
pub struct Policy {
    rules: Vec<Rule>,
}
/// A Statement.
#[derive(Debug, PartialEq, Clone)]
struct Rule {
    /// The Principal of a bucket's own policy.
    who: Whom,
    allows: bool,
    /// A bit for each action.
    acts: u128,
    on: Vec<Pattern>,
    /// It is NotResource: everything but these.
    others: bool,
    when: Vec<Test>,
}
/// For whom a Statement counts.
#[derive(Debug, PartialEq, Clone)]
enum Whom {
    /// For whoever has the policy.
    Holder,
    Everyone,
    /// For the ids of keys and the names of users, as `Rights::principal` has them.
    These(Vec<String>),
}
/// What a policy says to a question. A refusal wins over all else.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Verdict {
    Denied,
    Allowed,
    /// It says nothing of this.
    Nothing,
}

// ---- texts with stars ----

#[derive(Debug, PartialEq, Clone, Copy)]
enum Tok {
    One(char),
    /// ?
    Any,
    /// *
    Many,
    /// ${aws:username}
    Name,
}
type Pattern = Vec<Tok>;
/// `wild`: stars and question marks mean something.
fn pattern(s: &str, wild: bool) -> Result<Pattern, String> {
    let (mut o, mut rest) = (vec![], s);
    while let Some(c) = rest.chars().next() {
        if let Some(r) = rest.strip_prefix("${") {
            let (name, after) = r.split_once('}').ok_or_else(|| format!("\"{s}\" has a ${{ without an end."))?;
            o.push(match name {
                "*" | "?" | "$" => Tok::One(name.chars().next().unwrap()),
                n if n.eq_ignore_ascii_case("aws:username") => Tok::Name,
                _ => return Err(format!("KalkiDB doesn't know ${{{name}}}: there are ${{aws:username}}, ${{*}}, ${{?}} and ${{$}}.")),
            });
            rest = after;
            continue;
        }
        o.push(match c {
            '*' if wild => Tok::Many,
            '?' if wild => Tok::Any,
            c => Tok::One(c),
        });
        rest = &rest[c.len_utf8()..];
    }
    Ok(o)
}
/// With the name in its place, of which no letter is a star. None: it needs a name and there is none.
fn filled(p: &[Tok], name: &str) -> Option<Pattern> {
    if name.is_empty() && p.contains(&Tok::Name) {
        return None;
    }
    Some(p.iter().flat_map(|t| if *t == Tok::Name { name.chars().map(Tok::One).collect() } else { vec![*t] }).collect())
}
fn is_one(t: Tok, c: char, small: bool) -> bool {
    match t {
        Tok::One(x) => x == c || small && x.to_lowercase().eq(c.to_lowercase()),
        Tok::Any => true,
        _ => false,
    }
}
/// Is the text as the pattern says? `small`: large and small letters are the same.
fn fits(p: &[Tok], name: &str, text: &str, small: bool) -> bool {
    let Some(p) = filled(p, name) else { return false };
    let t: Vec<char> = text.chars().collect();
    let (mut i, mut j, mut star) = (0, 0, None);
    while j < t.len() {
        if p.get(i) == Some(&Tok::Many) {
            star = Some((i, j));
            i += 1;
        } else if p.get(i).is_some_and(|x| is_one(*x, t[j], small)) {
            (i, j) = (i + 1, j + 1);
        } else if let Some((s, from)) = star {
            // (the last star takes one more)
            star = Some((s, from + 1));
            (i, j) = (s + 1, from + 1);
        } else {
            return false;
        }
    }
    p[i..].iter().all(|x| *x == Tok::Many)
}
/// Is there a text that begins so, and is as the pattern says?
fn may_fit(p: &[Tok], name: &str, begin: &str) -> bool {
    let Some(p) = filled(p, name) else { return false };
    // the places in the pattern where one can be after the letters so far
    let open = |mut at: Vec<bool>| {
        (0..p.len()).for_each(|i| at[i + 1] |= at[i] && p[i] == Tok::Many);
        at
    };
    let mut at = vec![false; p.len() + 1];
    at[0] = true;
    at = open(at);
    for c in begin.chars() {
        let mut next = vec![false; p.len() + 1];
        for i in (0..p.len()).filter(|i| at[*i]) {
            if p[i] == Tok::Many {
                next[i] = true;
            } else if is_one(p[i], c, false) {
                next[i + 1] = true;
            }
        }
        at = open(next);
    }
    at.contains(&true)
}

// ---- conditions ----

#[derive(Debug, PartialEq, Clone)]
struct Test {
    how: How,
    /// It holds if none of the values is right.
    not: bool,
    /// It holds as well if nothing is known of it.
    if_there: bool,
    /// In small letters.
    of: String,
    is: Vec<Value>,
}
#[derive(Debug, PartialEq, Clone, Copy)]
enum How {
    Text {
        wild: bool,
        small: bool,
    },
    Number(Compared),
    Time(Compared),
    Truth,
    Address,
    /// Is there none?
    Missing,
}
#[derive(Debug, PartialEq, Clone, Copy)]
enum Compared {
    Same,
    Less,
    LessOrSame,
    More,
    MoreOrSame,
}
impl Compared {
    fn holds(self, o: Option<Ordering>) -> bool {
        o.is_some_and(|o| match self {
            Compared::Same => o.is_eq(),
            Compared::Less => o.is_lt(),
            Compared::LessOrSame => o.is_le(),
            Compared::More => o.is_gt(),
            Compared::MoreOrSame => o.is_ge(),
        })
    }
}
#[derive(Debug, PartialEq, Clone)]
enum Value {
    Text(Pattern),
    Number(f64),
    Truth(bool),
    /// An address or a range of them.
    Net(String),
}
/// What a condition can look at: its name, what it is, and for which actions there is one.
#[derive(Clone, Copy, PartialEq)]
enum Of {
    Text,
    Number,
    Time,
    Truth,
    Address,
}
const LISTS: [Act; 3] = [Act::ListBucket, Act::ListBucketVersions, Act::ListBucketMultipartUploads];
const VERSIONS: [Act; 5] = [Act::GetObjectVersion, Act::DeleteObjectVersion, Act::GetObjectVersionTagging, Act::PutObjectVersionTagging, Act::DeleteObjectVersionTagging];
const STORES: [Act; 1] = [Act::PutObject];
/// (No actions: for all.)
const KNOWN: [(&str, Of, &[Act]); 16] = [
    ("aws:SourceIp", Of::Address, &[]),
    ("aws:CurrentTime", Of::Time, &[]),
    ("aws:EpochTime", Of::Time, &[]),
    ("aws:SecureTransport", Of::Truth, &[]),
    ("aws:username", Of::Text, &[]),
    ("aws:Referer", Of::Text, &[]),
    ("aws:UserAgent", Of::Text, &[]),
    ("s3:authType", Of::Text, &[]),
    ("s3:prefix", Of::Text, &LISTS),
    ("s3:delimiter", Of::Text, &LISTS),
    ("s3:max-keys", Of::Number, &LISTS),
    ("s3:VersionId", Of::Text, &VERSIONS),
    ("s3:x-amz-acl", Of::Text, &STORES),
    ("s3:x-amz-storage-class", Of::Text, &STORES),
    ("s3:x-amz-metadata-directive", Of::Text, &STORES),
    ("s3:x-amz-server-side-encryption", Of::Text, &STORES),
];
/// What the name of an operator says: how it compares, and whether it wants the opposite.
fn operator(s: &str) -> Option<(How, bool)> {
    let text = |wild, small| How::Text { wild, small };
    Some(match s {
        "StringEquals" => (text(false, false), false),
        "StringNotEquals" => (text(false, false), true),
        "StringEqualsIgnoreCase" => (text(false, true), false),
        "StringNotEqualsIgnoreCase" => (text(false, true), true),
        "StringLike" => (text(true, false), false),
        "StringNotLike" => (text(true, false), true),
        "Bool" => (How::Truth, false),
        "IpAddress" => (How::Address, false),
        "NotIpAddress" => (How::Address, true),
        "Null" => (How::Missing, false),
        _ => {
            let (kind, how): (fn(Compared) -> How, _) = if let Some(h) = s.strip_prefix("Numeric") { (How::Number, h) } else { (How::Time, s.strip_prefix("Date")?) };
            match how {
                "Equals" => (kind(Compared::Same), false),
                "NotEquals" => (kind(Compared::Same), true),
                "LessThan" => (kind(Compared::Less), false),
                "LessThanEquals" => (kind(Compared::LessOrSame), false),
                "GreaterThan" => (kind(Compared::More), false),
                "GreaterThanEquals" => (kind(Compared::MoreOrSame), false),
                _ => return None,
            }
        }
    })
}
/// A time in milliseconds: 2026-12-31T00:00:00Z, the day alone, or the seconds since 1970.
fn time(s: &str) -> Option<i64> {
    from_iso(s).or_else(|| from_iso(&format!("{s}T00:00:00Z"))).or_else(|| s.parse::<i64>().ok().filter(|n| (0..1 << 40).contains(n)).map(|n| n * 1000))
}
fn truth(s: &str) -> Option<bool> {
    match &s.to_ascii_lowercase()[..] {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}
fn conditions(d: &El, acts: u128) -> Result<Vec<Test>, String> {
    if d.t != DOC {
        return Err("A Condition has operators with what they compare, as {\"IpAddress\": {\"aws:SourceIp\": \"10.0.0.0/8\"}}.".into());
    }
    let mut all = vec![];
    for op in iter(d.v) {
        let said = String::from_utf8_lossy(op.key).into_owned();
        let (name, if_there) = said.strip_suffix("IfExists").map_or((&said[..], false), |n| (n, true));
        let (how, not) = operator(name).filter(|o| !(if_there && o.0 == How::Missing)).ok_or_else(|| format!("KalkiDB doesn't know the condition {said}."))?;
        if op.t != DOC {
            return Err(format!("{said} in a Condition needs the name of what it compares."));
        }
        for e in iter(op.v) {
            let of = String::from_utf8_lossy(e.key).into_owned();
            let Some((_, kind, only)) = KNOWN.iter().find(|k| k.0.eq_ignore_ascii_case(&of)) else {
                return Err(format!("KalkiDB can't look at {of} in a Condition. It knows {}.", KNOWN.map(|k| k.0).join(", ")));
            };
            if !only.is_empty() && !only.iter().any(|a| acts & a.bit() != 0) {
                return Err(format!("The condition on {of} would never count: none of the actions in its Statement has one. It goes with {}.", only.iter().map(|a| a.name()).collect::<Vec<_>>().join(", ")));
            }
            let goes = match how {
                How::Missing => true,
                How::Text { .. } => *kind == Of::Text,
                How::Number(_) => *kind == Of::Number,
                How::Time(_) => *kind == Of::Time,
                How::Truth => *kind == Of::Truth,
                How::Address => *kind == Of::Address,
            };
            if !goes {
                return Err(format!("{said} can't compare {of}."));
            }
            let is = said_values(&e).ok_or_else(|| format!("{of} in a Condition has to be a text, or a list of them."))?;
            let is = is.iter().map(|v| value(how, v).map_err(|why| why.unwrap_or_else(|| format!("\"{v}\" is nothing that {said} can compare {of} with.")))).collect::<Result<_, _>>()?;
            all.push(Test { how, not, if_there, of: of.to_ascii_lowercase(), is });
        }
    }
    Ok(all)
}
/// A value, or a list of at least one. Numbers and truths can stand without quotes.
fn said_values(e: &El) -> Option<Vec<String>> {
    let one = |e: &El| match e.t {
        STR => e.as_str().map(String::from),
        BOOL => Some(e.truthy().to_string()),
        I32 | I64 | DOUBLE => Some(e.as_f64()).filter(|n| n.fract() == 0.0).map(|n| format!("{n}")),
        _ => None,
    };
    match e.t {
        ARRAY => e.items().map(|x| one(&x)).collect::<Option<Vec<_>>>().filter(|l| !l.is_empty()),
        _ => Some(vec![one(e)?]),
    }
}
fn value(how: How, v: &str) -> Result<Value, Option<String>> {
    Ok(match how {
        How::Text { wild, .. } => Value::Text(pattern(v, wild).map_err(Some)?),
        How::Number(_) => Value::Number(v.parse().ok().filter(|n: &f64| n.is_finite()).ok_or(None)?),
        How::Time(_) => Value::Number(time(v).ok_or(None)? as f64),
        How::Truth | How::Missing => Value::Truth(truth(v).ok_or(None)?),
        How::Address => {
            auth::range(v).map_err(|_| None)?;
            Value::Net(v.into())
        }
    })
}
impl Test {
    /// None: that can't be known yet.
    fn holds(&self, act: Act, name: &str, facts: &Facts) -> Option<bool> {
        // (a word that this kind of request doesn't have is missing for sure)
        let has = KNOWN.iter().any(|k| k.0.eq_ignore_ascii_case(&self.of) && (k.2.is_empty() || k.2.contains(&act)));
        let is = match &self.of[..] {
            "aws:username" => Some(name.to_string()).filter(|n| !n.is_empty()),
            "aws:currenttime" | "aws:epochtime" => Some(now_ms().to_string()),
            of => facts.get(of).filter(|_| has),
        };
        if is.is_none() && facts.unknown && has {
            return None;
        }
        if self.how == How::Missing {
            // (a prefix of nothing is none)
            let none = is.is_none_or(|v| v.is_empty());
            return Some(self.is.contains(&Value::Truth(none)));
        }
        let Some(is) = is else { return Some(self.not || self.if_there) };
        let right = |v: &Value| match (self.how, v) {
            (How::Text { small, .. }, Value::Text(p)) => fits(p, name, &is, small),
            (How::Number(c) | How::Time(c), Value::Number(n)) => c.holds(is.parse::<f64>().ok().and_then(|x| x.partial_cmp(n))),
            (How::Truth, Value::Truth(b)) => truth(&is) == Some(*b),
            (How::Address, Value::Net(net)) => is.parse().is_ok_and(|ip| auth::within(ip, net)),
            _ => false,
        };
        Some(self.is.iter().any(right) != self.not)
    }
}

// ---- the whole ----

impl Policy {
    /// Reads one. An error says what is wrong with it, for whoever has written it.
    pub fn read(text: &str) -> Result<Policy, String> {
        Policy::read_with(text, &|s| Rule::read(s))
    }
    /// The policy of a bucket, which says for whom it counts and is about this bucket alone.
    pub fn of_bucket(text: &str, bucket: &str) -> Result<Policy, String> {
        Policy::read_with(text, &|s| {
            let (who, rest) = (principal(s)?, doc(|o| iter(s).filter(|e| e.key != b"Principal").for_each(|e| o.el(&e))));
            let itself = format!("{ARN}{bucket}");
            for r in ["Resource", "NotResource"].iter().filter_map(|n| get(s, n.as_bytes())).filter_map(|e| texts(&e)).flatten() {
                if r.strip_prefix(&itself).is_none_or(|r| !r.is_empty() && !r.starts_with('/')) {
                    return Err(format!("The resource {r} is not in this bucket: it has to begin with {itself}."));
                }
            }
            Ok(Rule { who, ..Rule::read(&rest)? })
        })
    }
    fn read_with(text: &str, rule: &dyn Fn(&[u8]) -> Result<Rule, String>) -> Result<Policy, String> {
        if text.len() > LONGEST {
            return Err(format!("A policy can have {} KB.", LONGEST >> 10));
        }
        let d = json_text::read_most(text.as_bytes(), DOC, 8 * LONGEST).map_err(|_| "The policy is no JSON.")?;
        // (of two values with one name the reader keeps the last: whoever has written both may have meant the first)
        if colons(text) != names(&El { t: DOC, key: b"", v: &d.b }) {
            return Err("A name stands twice in one place of the policy.".into());
        }
        let mut rules = vec![];
        for e in iter(&d.b) {
            match (e.key, e.as_str()) {
                (b"Version", Some("2012-10-17")) | (b"Id", Some(_)) => {}
                (b"Version", _) => return Err("The Version of a policy has to be \"2012-10-17\".".into()),
                (b"Statement", _) if e.t == DOC => rules.push(rule(e.v)?),
                (b"Statement", _) if e.t == ARRAY && e.items().all(|s| s.t == DOC) => {
                    for s in e.items() {
                        rules.push(rule(s.v)?);
                    }
                }
                (k, _) => return Err(format!("The policy has a {} that means nothing.", String::from_utf8_lossy(k))),
            }
        }
        if rules.is_empty() || rules.len() > MOST_PARTS {
            return Err(format!("A policy has from 1 to {MOST_PARTS} Statements."));
        }
        Ok(Policy { rules })
    }
    /// Refuses everything. It takes the place of one that can't be read, which may have refused something.
    pub fn shut() -> Policy {
        Policy { rules: vec![Rule { who: Whom::Everyone, allows: false, acts: u128::MAX, on: vec![], others: true, when: vec![] }] }
    }
    /// All whom a bucket's policy names.
    pub fn named(&self) -> impl Iterator<Item = &String> {
        self.rules.iter().flat_map(|r| if let Whom::These(all) = &r.who { &all[..] } else { &[] })
    }
    /// What counts for this one of a bucket's policy. `principal`: empty for someone without a key. None: nothing.
    pub fn for_one(&self, principal: &str) -> Option<Policy> {
        let is = |r: &&Rule| match &r.who {
            Whom::These(all) => all.iter().any(|p| p == principal),
            _ => true,
        };
        let rules: Vec<Rule> = self.rules.iter().filter(is).cloned().collect();
        (!rules.is_empty()).then_some(Policy { rules })
    }
    /// What it says to this, asked by whoever has this name.
    pub fn verdict(&self, act: Act, bucket: &str, key: &str, name: &str, facts: &Facts) -> Verdict {
        let on = match act.kind() {
            Kind::All => String::new(),
            Kind::Bucket => bucket.to_string(),
            Kind::File => format!("{bucket}/{key}"),
        };
        let mut said = Verdict::Nothing;
        for r in self.rules.iter().filter(|r| r.acts & act.bit() != 0) {
            // (what can't be known yet refuses nothing, and does not stand in the way)
            if r.on.iter().any(|p| fits(p, name, &on, false)) == r.others || !r.when.iter().all(|t| t.holds(act, name, facts).unwrap_or(r.allows)) {
                continue;
            }
            if !r.allows {
                return Verdict::Denied;
            }
            said = Verdict::Allowed;
        }
        said
    }
    /// Could it allow this for some file of the bucket whose name begins so?
    pub fn may_allow(&self, act: Act, bucket: &str, begin: &str, name: &str) -> bool {
        let on = format!("{bucket}/{begin}");
        self.rules.iter().any(|r| r.allows && r.acts & act.bit() != 0 && (r.others || r.on.iter().any(|p| may_fit(p, name, &on))))
    }
    /// Does it allow anything that changes something?
    pub fn changes(&self) -> bool {
        self.rules.iter().any(|r| r.allows && Act::ALL.iter().any(|a| a.changes() && r.acts & a.bit() != 0))
    }
}
impl Rule {
    fn read(s: &[u8]) -> Result<Rule, String> {
        const FIELDS: [&str; 7] = ["Sid", "Effect", "Action", "NotAction", "Resource", "NotResource", "Condition"];
        if let Some(e) = iter(s).find(|e| !FIELDS.iter().any(|f| f.as_bytes() == e.key)) {
            return Err(match e.key {
                b"Principal" | b"NotPrincipal" => "A policy for keys, users and groups has no Principal: it counts for those who get it.".into(),
                k => format!("A Statement of the policy has a {} that means nothing.", String::from_utf8_lossy(k)),
            });
        }
        let allows = match get(s, b"Effect").as_ref().and_then(|e| e.as_str()) {
            Some("Allow") => true,
            Some("Deny") => false,
            _ => return Err("The Effect in a Statement has to be Allow or Deny.".into()),
        };
        // one of two fields, and whether it is the one that turns it round
        let either = |yes: &str, no: &str| match (get(s, yes.as_bytes()), get(s, no.as_bytes())) {
            (Some(e), None) => Ok((texts(&e).ok_or_else(|| format!("The {yes} in a Statement has to be a text, or a list of them."))?, false)),
            (None, Some(e)) => Ok((texts(&e).ok_or_else(|| format!("The {no} in a Statement has to be a text, or a list of them."))?, true)),
            _ => Err(format!("A Statement of the policy needs {yes} or {no}, and not both.")),
        };
        let (said, not) = either("Action", "NotAction")?;
        let named = said.iter().map(|a| actions(a)).collect::<Result<Vec<u128>, _>>()?;
        let (on, others) = either("Resource", "NotResource")?;
        let on = on.iter().map(|r| resource(r)).collect::<Result<Vec<_>, _>>()?;
        if !not && !others {
            for (a, bits) in said.iter().zip(&named) {
                goes_with(a, *bits, &on)?;
            }
        }
        let all = named.iter().fold(0, |a, b| a | b);
        let acts = if not { !all } else { all };
        let when = get(s, b"Condition").map_or(Ok(vec![]), |c| conditions(&c, acts))?;
        Ok(Rule { who: Whom::Holder, allows, acts, on, others, when })
    }
}
/// Whom a Statement of a bucket's policy names. A key is a user with its id for a name; a user of another database than admin has that before
/// the name, as a path: arn:aws:iam:::user/shop/ann. The account, twelve digits with AWS, says nothing here.
fn principal(s: &[u8]) -> Result<Whom, String> {
    const HOW: &str = "The Principal has to be \"*\", or {\"AWS\": \"arn:aws:iam:::user/<name>\"} with the id of a key or the name of a user, or a list of these.";
    let who = get(s, b"Principal").ok_or("A Statement in the policy of a bucket needs a Principal, which says for whom it counts.")?;
    let all = match who.t {
        DOC if iter(who.v).count() == 1 => get(who.v, b"AWS").and_then(|a| texts(&a)).ok_or(HOW)?,
        _ => return if who.as_str() == Some("*") { Ok(Whom::Everyone) } else { Err(HOW.into()) },
    };
    if all == ["*"] {
        return Ok(Whom::Everyone);
    }
    let one = |a: &String| {
        let (account, name) = a.strip_prefix("arn:aws:iam::")?.split_once(":user/")?;
        let fits = (account.is_empty() || account.len() == 12 && account.bytes().all(|c| c.is_ascii_digit())) && !name.is_empty() && !name.contains(['*', '?']);
        fits.then(|| name.to_string())
    };
    all.iter().map(one).collect::<Option<Vec<_>>>().map(Whom::These).ok_or_else(|| HOW.into())
}
/// The actions that a text names, as "s3:GetObject" or "s3:Get*".
fn actions(a: &str) -> Result<u128, String> {
    if a == "*" || a.eq_ignore_ascii_case("s3:*") {
        return Ok(u128::MAX);
    }
    let p = pattern(a, true)?;
    let bits = Act::ALL.iter().filter(|x| !x.name().is_empty() && fits(&p, "", x.name(), true)).fold(0, |b, x| b | x.bit());
    if bits == 0 { Err(format!("KalkiDB has no action {a}.")) } else { Ok(bits) }
}
fn resource(r: &str) -> Result<Pattern, String> {
    let name = if r == "*" { r } else { r.strip_prefix(ARN).filter(|n| !n.is_empty()).ok_or_else(|| format!("The resource {r} has to begin with {ARN} and name a bucket, as {ARN}photos/2026/*."))? };
    if name.starts_with('/') {
        return Err(format!("The resource {r} names no bucket."));
    }
    pattern(name, true)
}
/// An action on files needs a resource with files, and one on a bucket the bucket itself. S3 says so too: it is a mistake that would do nothing.
fn goes_with(said: &str, bits: u128, on: &[Pattern]) -> Result<(), String> {
    let can = |k: Kind| match k {
        Kind::File => on.iter().any(|p| p.contains(&Tok::Many) || p.contains(&Tok::One('/'))),
        // (up to its first star it has to be the name of a bucket alone)
        _ => on.iter().any(|p| p.iter().position(|t| *t == Tok::One('/')).is_none_or(|slash| p[..slash].contains(&Tok::Many))),
    };
    if Act::ALL.iter().filter(|a| bits & a.bit() != 0).any(|a| can(a.kind())) {
        return Ok(());
    }
    Err(format!("The action {said} does not go with its resource. What is done with files needs {ARN}<bucket>/*, and what is done with a bucket {ARN}<bucket>."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Verdict::*;
    fn one(statement: &str) -> Result<Policy, String> {
        Policy::read(&format!("{{\"Version\":\"2012-10-17\",\"Statement\":[{statement}]}}"))
    }
    #[test]
    fn stars() {
        let is = |p: &str, t: &str| fits(&pattern(p, true).unwrap(), "me*", t, false);
        assert!(is("a*c", "abbc") && is("*", "") && is("a?c", "aüc") && is("*a*b", "xaab") && is("", "") && is("a**", "a"));
        assert!(!is("a*c", "abcd") && !is("a?", "a") && !is("a", "A") && !is("", "a") && !is("*ab", "aba"));
        // what stands for a star, and a name with one, are no stars
        assert!(is("${*}a", "*a") && !is("${*}a", "xa") && is("h/${aws:username}/*", "h/me*/x") && !is("h/${aws:username}/*", "h/mex/x"));
        assert!(!fits(&pattern("h/${aws:username}", true).unwrap(), "", "h/", false));
        assert!(pattern("${aws:userid}", true).is_err() && pattern("${aws", true).is_err());
        let may = |p: &str, t: &str| may_fit(&pattern(p, true).unwrap(), "me", t);
        assert!(may("b/in/*", "b/") && may("b/in/*", "b/in/x") && may("b/in/*", "b/i") && may("*", "b/") && may("b*/x", "b/y/") && !may("b/in/*", "b/out/") && !may("b", "b/"));
    }
    #[test]
    fn a_folder() {
        let p = one(r#"{"Effect":"Allow","Action":["s3:GetObject","s3:PutObject"],"Resource":"arn:aws:s3:::box/in/*"},
            {"Effect":"Allow","Action":"s3:ListBucket","Resource":"arn:aws:s3:::box","Condition":{"StringLike":{"s3:prefix":"in/*"}}},
            {"Effect":"Deny","Action":"s3:Get*","Resource":"arn:aws:s3:::box/in/secret*"}"#)
        .unwrap();
        let f = Facts::default();
        let of = |a, key| p.verdict(a, "box", key, "k", &f);
        assert_eq!(
            [of(Act::GetObject, "in/a"), of(Act::GetObject, "out/a"), of(Act::GetObject, "in/secret.txt"), of(Act::PutObject, "in/secret.txt"), of(Act::DeleteObject, "in/a")],
            [Allowed, Nothing, Denied, Allowed, Nothing]
        );
        let list = |prefix: &str| p.verdict(Act::ListBucket, "box", "", "k", &Facts::default().with("s3:prefix", prefix));
        assert_eq!([list("in/"), list("in/a"), list(""), list("inn")], [Allowed, Allowed, Nothing, Nothing]);
        assert_eq!(p.verdict(Act::GetObject, "boxes", "in/a", "k", &f), Nothing);
        assert!(p.may_allow(Act::GetObject, "box", "", "k") && !p.may_allow(Act::GetObject, "box", "out/", "k"));
    }
    #[test]
    fn conditions_hold() {
        let says = |when: &str, facts: &Facts| one(&format!(r#"{{"Effect":"Allow","Action":"*","Resource":"*","Condition":{when}}}"#)).unwrap().verdict(Act::ListBucket, "b", "", "me", facts) == Allowed;
        let from = |ip: &str| {
            let mut f = Facts::default();
            f.from = ip.parse().ok();
            f
        };
        let ip = r#"{"IpAddress":{"aws:SourceIp":["10.0.0.0/8","::1"]}}"#;
        assert!(says(ip, &from("10.1.2.3")) && says(ip, &from("::1")) && !says(ip, &from("11.0.0.1")) && !says(ip, &Facts::default()));
        // nobody knows: a positive one doesn't hold, a negative one does
        assert!(says(r#"{"NotIpAddress":{"aws:sourceip":"10.0.0.0/8"}}"#, &Facts::default()) && says(r#"{"IpAddressIfExists":{"aws:SourceIp":"10.0.0.0/8"}}"#, &Facts::default()));
        assert!(says(ip, &Facts::unknown()));
        let f = Facts::default().with("s3:prefix", "a/").with("s3:max-keys", "10").with("aws:securetransport", "true").with("s3:x-amz-acl", "private");
        for (when, yes) in [
            (r#"{"StringEquals":{"s3:prefix":["","a/"]}}"#, true),
            (r#"{"StringEquals":{"s3:prefix":"a*"}}"#, false),
            (r#"{"StringNotLike":{"s3:prefix":["b*","a*"]}}"#, false),
            (r#"{"StringEqualsIgnoreCase":{"s3:prefix":"A/"}}"#, true),
            (r#"{"NumericLessThanEquals":{"s3:max-keys":10}}"#, true),
            (r#"{"NumericLessThan":{"s3:max-keys":"10"}}"#, false),
            (r#"{"Bool":{"aws:SecureTransport":true}}"#, true),
            (r#"{"Bool":{"aws:SecureTransport":"false"}}"#, false),
            (r#"{"DateGreaterThan":{"aws:CurrentTime":"2020-01-01T00:00:00Z"}}"#, true),
            (r#"{"DateLessThan":{"aws:EpochTime":"1600000000"}}"#, false),
            (r#"{"Null":{"s3:delimiter":"true"}}"#, true),
            (r#"{"Null":{"s3:prefix":"true"}}"#, false),
            (r#"{"StringEquals":{"aws:username":"${aws:username}"},"Null":{"s3:max-keys":false}}"#, true),
            (r#"{"StringLike":{"aws:Referer":"*"}}"#, false),
            // (a list has no such header, whatever was sent)
            (r#"{"StringLike":{"s3:x-amz-acl":"*"}}"#, false),
        ] {
            assert_eq!(says(when, &f), yes, "{when}");
        }
    }
    #[test]
    fn all_but() {
        let p = one(r#"{"Effect":"Allow","NotAction":"s3:Delete*","NotResource":"arn:aws:s3:::box/private/*"}"#).unwrap();
        let of = |a, key| p.verdict(a, "box", key, "k", &Facts::default());
        assert_eq!([of(Act::GetObject, "a"), of(Act::DeleteObject, "a"), of(Act::GetObject, "private/a")], [Allowed, Nothing, Nothing]);
    }
    /// Each says something that we can't do, or nothing at all.
    #[test]
    fn what_is_not_understood_is_refused() {
        const GOOD: &str = r#"{"Effect":"Allow","Action":"s3:ListBucket","Resource":"arn:aws:s3:::box","Condition":{"StringLike":{"s3:prefix":"a"}}}"#;
        assert!(one(GOOD).is_ok());
        for (from, to) in [
            (r#""Allow""#, r#""allow""#),
            (r#""Effect":"Allow","#, ""),
            (r#""Effect":"Allow""#, r#""Effect":"Allow","Principal":"*""#),
            (r#""Effect":"Allow""#, r#""Effect":"Allow","Effect":"Deny""#),
            ("s3:ListBucket", "s3:ListBuckets"),
            ("s3:ListBucket", "admin:*"),
            ("s3:ListBucket", "s3:GetObject"),
            (r#""s3:ListBucket""#, "[]"),
            ("arn:aws:s3:::box", "box"),
            ("arn:aws:s3:::box", "arn:aws:s3:::"),
            ("arn:aws:s3:::box", "arn:aws:s3:::box/*"),
            ("arn:aws:s3:::box", "arn:aws:s3:::${aws:userid}"),
            ("StringLike", "ForAllValues:StringLike"),
            ("StringLike", "NumericEquals"),
            ("StringLike", "NullIfExists"),
            ("s3:prefix", "aws:SourceVpc"),
            ("s3:prefix", "s3:VersionId"),
            (r#":"a"}"#, r#":[]}"#),
            (r#"{"s3:prefix":"a"}"#, r#""a""#),
            (r#"{"StringLike":{"s3:prefix":"a"}}"#, r#"{"IpAddress":{"aws:SourceIp":"10.0.0.0/40"}}"#),
            (r#"{"StringLike":{"s3:prefix":"a"}}"#, r#"{"DateLessThan":{"aws:CurrentTime":"tomorrow"}}"#),
            ("Condition", "Conditions"),
        ] {
            let bad = GOOD.replace(from, to);
            assert!(bad != GOOD && one(&bad).is_err(), "{bad}");
        }
        assert!(Policy::read("").is_err() && Policy::read("{}").is_err() && Policy::read(r#"{"Version":"2008-10-17","Statement":[]}"#).is_err());
    }
    #[test]
    fn of_a_bucket() {
        let read =
            |who: &str, on: &str| Policy::of_bucket(&format!(r#"{{"Statement":{{"Effect":"Deny","Principal":{who},"Action":"s3:GetObject","Resource":"arn:aws:s3:::{on}"}}}}"#), "box").map(|p| p.rules[0].who.clone());
        let these = |all: &[&str]| Ok(Whom::These(all.iter().map(|s| s.to_string()).collect()));
        assert_eq!((read(r#""*""#, "box/*"), read(r#"{"AWS":"*"}"#, "box/*")), (Ok(Whom::Everyone), Ok(Whom::Everyone)));
        assert_eq!(read(r#"{"AWS":["arn:aws:iam:::user/K1","arn:aws:iam::123456789012:user/shop/ann"]}"#, "box/a*"), these(&["K1", "shop/ann"]));
        for who in [
            r#""K1""#,
            r#"{"AWS":"K1"}"#,
            r#"{"AWS":["*","arn:aws:iam:::user/a"]}"#,
            r#"{"AWS":"arn:aws:iam::1:user/a"}"#,
            r#"{"AWS":"arn:aws:iam:::root"}"#,
            r#"{"AWS":"arn:aws:iam:::user/*"}"#,
            r#"{"AWS":"*","Service":"a"}"#,
            "{}",
            "[]",
        ] {
            assert!(read(who, "box/*").is_err(), "{who}");
        }
        assert!(read(r#""*""#, "boxes/*").is_err() && read(r#""*""#, "*").is_err() && one(r#"{"Effect":"Deny","Action":"*","Resource":"*"}"#).is_ok());
        let p = Policy::of_bucket(r#"{"Statement":{"Effect":"Allow","Principal":{"AWS":"arn:aws:iam:::user/K1"},"Action":"s3:GetObject","Resource":"arn:aws:s3:::box/*"}}"#, "box").unwrap();
        assert!(p.for_one("K1").is_some() && p.for_one("K2").is_none() && p.for_one("").is_none() && p.named().eq(["K1"]));
    }
    #[test]
    fn what_changes() {
        let of = |a: &str| one(&format!(r#"{{"Effect":"Allow","Action":"{a}","Resource":"*"}}"#)).unwrap().changes();
        assert!(!of("s3:Get*") && of("s3:Put*") && of("*") && !of("s3:ListBucket"));
    }
}
