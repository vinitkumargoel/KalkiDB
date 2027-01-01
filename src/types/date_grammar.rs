//! What dates in free text look like, and finding the parts of such a text.
//!
//! These are the rules of timelib by Derick Rethans, the library that MongoDB reads dates with (see timelib-LICENSE.txt).
//! The next part of a text is the longest that any rule matches; between equals the first rule wins.
use crate::base::work;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::LazyLock;

/// Parts of the patterns below, which use them as <name>. A small letter in a pattern stands for a capital one too,
/// except between brackets.
const PARTS: &[(&str, &str)] = &[
    ("sp", "([ \t]+|(\u{a0})+|(\u{202f})+)"),
    ("frac", ".[0-9]+"),
    ("h24", "([01]?[0-9]|2[0-4])"),
    ("hh24", "([01][0-9]|2[0-4])"),
    ("h12", "(0?[1-9]|1[0-2])"),
    ("min", "[0-5]?[0-9]"),
    ("mm", "[0-5][0-9]"),
    ("sec", "([0-5]?[0-9]|60)"),
    ("ss", "([0-5][0-9]|60)"),
    ("ampm", "([AaPp].?[Mm].?[\0\t ])"),
    ("tz", "([(]?[A-Za-z]{1,6}[)]?|[A-Z][a-z]+([_/-][A-Za-z]+)+)"),
    ("shift", "((GMT)?[+-](<h24>(:?<min>)?|<hh24><mm><ss>|<hh24>:<mm>:<ss>))"),
    ("month", "(0?[0-9]|1[0-2])"),
    ("day", "(([0-2]?[0-9]|3[01])([s][t]|[n][d]|[r][d]|[t][h])?)"),
    ("year", "[0-9]{1,4}"),
    ("y4", "[0-9]{4}"),
    ("yday", "(00[1-9]|0[1-9][0-9]|[12][0-9][0-9]|3[0-5][0-9]|36[0-6])"),
    ("week", "(0[1-9]|[1-4][0-9]|5[0-3])"),
    ("MM", "(0[0-9]|1[0-2])"),
    ("DD", "(0[0-9]|[12][0-9]|3[01])"),
    ("dayname", "(sun|mon|tue|wed|thu|fri|sat|(sun|mon|tues|wednes|thurs|fri|satur)days?)"),
    ("daytext", "(<dayname>|weekdays?)"),
    ("mon", "(jan|feb|mar|apr|may|jun|jul|aug|sept?|oct|nov|dec)"),
    ("monthname", "(<mon>|january|february|march|april|june|july|august|september|october|november|december)"),
    ("monthtext", "(<monthname>|I|II|III|IV|V|VI|VII|VIII|IX|X|XI|XII)"),
    ("t24", "t?<h24>[:.]<min>"),
    ("nosep", "[ .\t-]*"),
    ("noyear", "<monthtext><nosep><day>([,.stndrh\t ]+|[\0])"),
    ("nth", "(first|second|third|fourth|fifth|sixth|seventh|eighth?|ninth|tenth|eleventh|twelfth)"),
    ("next", "(next|last|previous|this)"),
    ("unit", "(ms|\u{b5}s|(msec|millisecond|\u{b5}sec|microsecond|usec|sec|second|min|minute|hour|day|fortnight|forthnight|month|year)s?|weeks|<daytext>)"),
];
/// Patterns, and the steps that take what they match apart; see `Reader::step`.
const RULES: &[(&str, &str)] = &[
    ("yesterday", "U<"),
    ("now", ""),
    ("noon", "UTN"),
    ("midnight|today", "U"),
    ("tomorrow", "U>"),
    ("@-?[0-9]+", "VUO@"),
    ("@-?[0-9]+.[0-9]{0,6}", "VUO&"),
    ("(first|last) day of", "U|"),
    ("(back|front) of <h24>(<sp>?<ampm>)?", "UTb"),
    ("(<nth>|<next>)<sp><dayname><sp>of", "q"),
    ("<h12><sp>?<ampm>|<h12>[:.]<mm><sp>?<ampm>|<h12>[:.]<min>[:.]<ss><sp>?<ampm>", "ThIS p"),
    ("<h12>:<mm>:<ss>[:.][0-9]+<ampm>", "ThiSF p"),
    ("t<h24>|<t24>|<t24>[:.]<sec>|<t24>[:.]<sec><frac>", "ThISfz"),
    ("t?<hh24><mm>", "l"),
    ("t?<hh24><mm><ss>", "Thisz"),
    ("<month>/<day>|<month>/<day>/<year>", "Dmd/Y"),
    ("[+-]?<y4>-<MM>-<DD>|<y4>/<MM>/<DD>/?|<y4>/<month>/<day>", "Dgmd"),
    ("[0-9]{2}-<MM>-<DD>", "DYmd"),
    ("[+-][0-9]{5,19}-<MM>-<DD>", "DGmd"),
    ("<y4>-<month>", "DYm1"),
    ("<year>-<month>-<day>", "DYmd"),
    ("<day>[ \t.-]*<monthtext>[ \t.-]*<year>", "DdxnY"),
    ("<day>[.\t-]<month>[.-]<y4>", "Ddmy"),
    ("<day>[.\t]<month>.[0-9]{2}", "DdmY"),
    ("<monthtext><nosep><y4>", "DnY1"),
    ("<y4><nosep><monthtext>", "DYn1"),
    ("<monthtext><nosep><day>[,.stndrh\t ]+<year>|<noyear>", "DndY"),
    ("<day><nosep><monthtext>", "Ddxn"),
    ("<y4><MM><DD>", "Dymd"),
    (
        "<y4><MM><DD>T<h24>:<mm>:<ss>|<y4><MM><DD>t<h24><mm><ss>|<y4>-<MM>-<DD>T<hh24>:<mm>:<ss><frac><shift>?|<y4>-<month>-<day>T<h24>:<min>:<sec>|<y4>:<MM>:<DD> <hh24>:<mm>:<ss>",
        "TDymdhisfz",
    ),
    ("<y4>[.-]?<yday>", "DYj"),
    ("<y4>-?W<week>-?[0-7]", "Dw"),
    ("<y4>-?W<week>", "DW"),
    ("<mon>-<DD>-<year>", "DndY"),
    ("<year>-<mon>-<DD>", "DYnd"),
    ("<day>/<mon>/<y4>:<hh24>:<mm>:<ss><sp><shift>", "TDdnyhis Z"),
    ("<y4>", "y"),
    ("ago", "a"),
    ("<daytext>", "Uk"),
    ("<next><sp>week", "R"),
    ("(<nth>|<next>)<sp><unit>", "r"),
    ("<monthname>", "Dn"),
    ("<shift>|<tz>", "O Z"),
    ("<noyear>(<h12>[:.]<mm><sp>?<ampm>|<h12>[:.]<min>[:.]<ss><sp>?<ampm>)", "DndThiSfp"),
    ("<noyear>(<t24>|<t24>[:.]<sec>|<t24>[:.]<ss><sp>?(<shift>|<tz>))", "DndThi:z"),
    ("[+-]*[ \t]*[0-9]{1,13}<sp>?(<unit>|week)", "+"),
    ("[.,\0\n]|<sp>", ""),
    ("[^]", "?"),
];

/// A pattern that was read.
enum Re {
    Set(Set),
    Seq(Vec<Re>),
    Or(Vec<Re>),
    /// At least and at most so often.
    Times(Box<Re>, usize, Option<usize>),
}
type Set = [u64; 4];
fn has(s: &Set, b: u8) -> bool {
    s[b as usize / 64] >> (b % 64) & 1 == 1
}
fn put(s: &mut Set, b: u8) {
    s[b as usize / 64] |= 1 << (b % 64);
}
impl Re {
    fn or(p: &mut &[u8]) -> Re {
        let mut v = vec![Re::seq(p)];
        while let [b'|', rest @ ..] = p {
            *p = rest;
            v.push(Re::seq(p));
        }
        Re::Or(v)
    }
    fn seq(p: &mut &[u8]) -> Re {
        let mut v = vec![];
        while let Some(&c) = p.first().filter(|c| !b"|)".contains(c)) {
            *p = &p[1..];
            let one = match c {
                b'(' => {
                    let r = Re::or(p);
                    *p = &p[1..];
                    r
                }
                b'<' => {
                    let n = p.iter().position(|c| *c == b'>').unwrap_or(0);
                    let part = PARTS.iter().find(|x| x.0.as_bytes() == &p[..n]).expect("a part of patterns");
                    *p = &p[n + 1..];
                    Re::or(&mut part.1.as_bytes())
                }
                b'[' => Re::Set(set(p)),
                c => {
                    let mut s = [0; 4];
                    put(&mut s, c);
                    put(&mut s, c.to_ascii_uppercase());
                    Re::Set(s)
                }
            };
            v.push(Re::times(p, one));
        }
        Re::Seq(v)
    }
    fn times(p: &mut &[u8], one: Re) -> Re {
        let (used, min, max) = match p {
            [b'?', ..] => (1, 0, Some(1)),
            [b'*', ..] => (1, 0, None),
            [b'+', ..] => (1, 1, None),
            [b'{', ..] => {
                let n = p.iter().position(|c| *c == b'}').unwrap_or(0);
                let s = std::str::from_utf8(&p[1..n]).unwrap_or("");
                let (a, b) = s.split_once(',').unwrap_or((s, s));
                (n + 1, a.parse().unwrap_or(0), b.parse().ok())
            }
            _ => return one,
        };
        *p = &p[used..];
        Re::Times(Box::new(one), min, max)
    }
}
/// What stands between brackets. Nothing after ^ is any byte.
fn set(p: &mut &[u8]) -> Set {
    let mut s = [0; 4];
    let end = p.iter().position(|c| *c == b']').unwrap_or(p.len());
    let mut items = &p[..end];
    *p = &p[end + 1..];
    if items == b"^" {
        return [u64::MAX; 4];
    }
    while let [a, rest @ ..] = items {
        let (to, rest) = if let [b'-', b, rest @ ..] = rest { (*b, rest) } else { (*a, rest) };
        (*a..=to).for_each(|b| put(&mut s, b));
        items = rest;
    }
    s
}

/// Where the matching of patterns can be.
enum Node {
    Byte(Set, u32),
    Both(u32, u32),
    /// This rule matches.
    End(u8),
}
struct Graph {
    nodes: Vec<Node>,
    starts: Vec<u32>,
    /// Bytes that no pattern tells apart have the same number.
    kinds: [u8; 256],
    count: usize,
}
static GRAPH: LazyLock<Graph> = LazyLock::new(|| {
    let mut g = Graph { nodes: vec![], starts: vec![], kinds: [0; 256], count: 0 };
    for (i, (p, _)) in RULES.iter().enumerate() {
        let end = g.add(Node::End(i as u8));
        let start = g.build(&Re::or(&mut p.as_bytes()), end);
        g.starts.push(start);
    }
    let sets: Vec<&Set> = g.nodes.iter().filter_map(|n| if let Node::Byte(s, _) = n { Some(s) } else { None }).collect();
    let mut seen: HashMap<Vec<bool>, u8> = HashMap::new();
    let kinds = std::array::from_fn(|b| {
        let n = seen.len() as u8;
        *seen.entry(sets.iter().map(|s| has(s, b as u8)).collect()).or_insert(n)
    });
    (g.kinds, g.count) = (kinds, seen.len());
    g
});
impl Graph {
    fn add(&mut self, n: Node) -> u32 {
        self.nodes.push(n);
        self.nodes.len() as u32 - 1
    }
    /// Adds a pattern that goes on at a node, and returns where it starts.
    fn build(&mut self, r: &Re, next: u32) -> u32 {
        match r {
            Re::Set(s) => self.add(Node::Byte(*s, next)),
            Re::Seq(v) => v.iter().rev().fold(next, |next, r| self.build(r, next)),
            Re::Or(v) => {
                let starts: Vec<u32> = v.iter().map(|r| self.build(r, next)).collect();
                starts.into_iter().reduce(|a, b| self.add(Node::Both(a, b))).unwrap_or(next)
            }
            Re::Times(r, min, max) => {
                let mut at = next;
                match max {
                    Some(max) => {
                        for _ in *min..*max {
                            let more = self.build(r, at);
                            at = self.add(Node::Both(more, next));
                        }
                    }
                    None => {
                        at = self.add(Node::Both(next, next));
                        let more = self.build(r, at);
                        self.nodes[at as usize] = Node::Both(more, next);
                    }
                }
                (0..*min).fold(at, |at, _| self.build(r, at))
            }
        }
    }
    /// Everywhere the matching is without another byte.
    fn reach(&self, from: impl IntoIterator<Item = u32>) -> Vec<u32> {
        let mut todo: Vec<u32> = from.into_iter().collect();
        let mut v = vec![];
        let mut seen = vec![false; self.nodes.len()];
        while let Some(n) = todo.pop() {
            if std::mem::replace(&mut seen[n as usize], true) {
                continue;
            }
            match self.nodes[n as usize] {
                Node::Both(a, b) => todo.extend([a, b]),
                _ => v.push(n),
            }
        }
        v.sort_unstable();
        v
    }
}

/// All places the matching can be at once, with what comes after each kind of byte as far as it is known.
struct State {
    nodes: Vec<u32>,
    rule: Option<u8>,
    next: Vec<u16>,
}
const UNKNOWN: u16 = u16::MAX;
/// No pattern matches any more.
const DEAD: u16 = u16::MAX - 1;
#[derive(Default)]
struct States {
    all: Vec<State>,
    find: HashMap<Vec<u32>, u16>,
}
thread_local! {
    /// They are found when a text first needs them. There are about two thousand, of which few are ever used. Each thread has its own, so that
    /// reading a date never waits for a lock.
    static STATES: RefCell<States> = RefCell::default();
}
impl States {
    fn id(&mut self, g: &Graph, nodes: Vec<u32>) -> u16 {
        if nodes.is_empty() {
            return DEAD;
        }
        if let Some(i) = self.find.get(&nodes) {
            return *i;
        }
        let rule = nodes.iter().filter_map(|n| if let Node::End(r) = g.nodes[*n as usize] { Some(r) } else { None }).min();
        let i = self.all.len() as u16;
        self.find.insert(nodes.clone(), i);
        self.all.push(State { nodes, rule, next: vec![UNKNOWN; g.count] });
        i
    }
    fn after(&mut self, g: &Graph, at: u16, b: u8) -> u16 {
        let kind = g.kinds[b as usize] as usize;
        let known = self.all[at as usize].next[kind];
        if known != UNKNOWN {
            return known;
        }
        let on = |n: &u32| if let Node::Byte(s, next) = &g.nodes[*n as usize] { has(s, b).then_some(*next) } else { None };
        let nodes = g.reach(self.all[at as usize].nodes.iter().filter_map(on));
        let next = self.id(g, nodes);
        self.all[at as usize].next[kind] = next;
        next
    }
}
/// So far is a text read on without a rule that fits.
const AHEAD: usize = 256;
/// The steps for the next part of a text, and where it ends. The text must not be at its end; it is as if a zero followed.
pub fn next(text: &[u8], from: usize) -> (&'static str, usize) {
    let g = &*GRAPH;
    STATES.with_borrow_mut(|s| {
        if s.all.is_empty() {
            let start = g.reach(g.starts.iter().copied());
            s.id(g, start);
        }
        let (mut state, mut at, mut best) = (0, from, (RULES.len() - 1, from + 1));
        // (what nothing came of for so long is no date, and each place of a long text would be read up to its end)
        while at <= text.len() && at - from <= best.1 - from + AHEAD {
            state = s.after(g, state, text.get(at).copied().unwrap_or(0));
            if state == DEAD {
                break;
            }
            at += 1;
            if let Some(r) = s.all[state as usize].rule {
                best = (r as usize, at);
            }
        }
        work::more((at - from) / 8 + 1);
        (RULES[best.0].1, best.1)
    })
}
