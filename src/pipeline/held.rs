//! Groups documents without making those that the stages in front of a $group would give. One look through a document finds
//! every field that is read, and what $set, $project and $unset compute stays in memory, to be read as often as needed.
//! A $match between them looks at what is held there, too.
use crate::language::{acc::{self, AccDef}, expr::{Ctx, Ex, FIELD, Held}, project::{Proj, Top}, query::{M, P, Path}};
use crate::pipeline::{groups::Key, stage::Stage, whole::{Given, Whole}};
use crate::types::bson::*;
use crate::base::{err::*, work};

/// Pipelines that hold more at a time go the usual way.
const MOST: usize = 1 << 10;
/// So many need no memory of their own.
const FEW: usize = 16;
/// Larger computed values also go the usual way, which has limits for them.
const LARGE: usize = 1 << 20;

/// Projections and filters between them, if there are any, and the $group after them or those that begin the pipelines of a $facet, reading what is held instead of documents.
pub struct Fast {
    /// The names of the document's fields that are read.
    names: Vec<Box<[u8]>>,
    /// What the projections compute: first what needs only the document, then what also needs that, and so on. A thousand of them that
    /// set one field after the other make a single step.
    steps: Vec<Vec<Ex>>,
    /// What a document has to meet once so many steps were made. None: there are no filters.
    tests: Vec<(usize, Test)>,
    pub groups: Vec<(Key, Vec<AccDef>)>,
    /// The same for documents where whole numbers are enough.
    whole: Option<Whole>,
}

type Taker<'f> = dyn FnMut(usize, V, &Ctx) -> Res<()> + 'f;

/// A filter for values that are held.
enum Test {
    All(Vec<Test>),
    Any(Vec<Test>),
    Not(Box<Test>),
    /// What gives the value of the path's first field, and what is asked of what the path reaches.
    Field(Ex, Path, P),
    Expr(Ex),
}
impl Test {
    /// None: it asks for more than some fields.
    fn new(m: &M, names: &mut Names, step: usize) -> Option<Test> {
        let mut each = |v: &[M]| v.iter().map(|m| Test::new(m, names, step)).collect::<Option<Vec<_>>>();
        Some(match m {
            M::True => Test::All(vec![]),
            M::False => Test::Any(vec![]),
            M::And(v) => Test::All(each(v)?),
            M::Or(v) => Test::Any(each(v)?),
            M::Not(m) => Test::Not(Box::new(Test::new(m, names, step)?)),
            M::Path(p, what) => {
                let mut e = Ex::Path(None, vec![p.segs.first()?.clone()]);
                names.change(&mut e, step)?;
                Test::Field(e, p.clone(), what.clone())
            }
            M::Expr(e) => {
                let mut e = (**e).clone();
                names.change(&mut e, step)?;
                Test::Expr(e)
            }
            _ => return None,
        })
    }
    fn holds(&self, c: &Ctx) -> Res<bool> {
        Ok(match self {
            Test::All(v) => {
                for t in v {
                    if !t.holds(c)? {
                        return Ok(false);
                    }
                }
                true
            }
            Test::Any(v) => {
                for t in v {
                    if t.holds(c)? {
                        return Ok(true);
                    }
                }
                false
            }
            Test::Not(t) => !t.holds(c)?,
            Test::Field(e, p, what) => p.passes(&e.eval(c)?.el(), what),
            Test::Expr(e) => e.eval(c)?.el().truthy(),
        })
    }
}
/// Is this a filter that new() may take? It is asked before anything is copied.
fn takes(m: &M) -> bool {
    match m {
        M::True | M::False | M::Path(..) | M::Expr(_) => true,
        M::And(v) | M::Or(v) => v.iter().all(takes),
        M::Not(m) => takes(m),
        _ => false,
    }
}
/// How many projections and filters stand before the $group or $facet that ends them, if nothing else does. Filters that come first are left to
/// those who have the document.
fn before(stages: &[Stage]) -> Option<usize> {
    let n = stages.iter().position(|s| !matches!(s, Stage::Project(_)) && !matches!(s, Stage::Match(m) if takes(m)))?;
    (matches!(stages[n], Stage::Group(..) | Stage::Facet(_)) && !matches!(stages[0], Stage::Match(_))).then_some(n)
}

/// Where the value of a field is.
#[derive(Clone, Copy)]
enum At {
    /// Computed in this step, as this one of its expressions.
    Step(usize, usize),
    /// In the document, under its own name.
    Doc,
    Nowhere,
}
/// What is known about fields while projections are looked at.
struct Names {
    known: Vec<(Box<[u8]>, At)>,
    /// Are all others in the document?
    open: bool,
    read: Vec<Box<[u8]>>,
    /// How many places read them.
    reads: usize,
    /// What comes behind a filter is only worked out for what passes it: not before this step.
    from: usize,
}
impl Names {
    fn at(&self, name: &[u8]) -> At {
        let other = if self.open { At::Doc } else { At::Nowhere };
        self.known.iter().find(|x| *x.0 == *name).map_or(other, |x| x.1)
    }
    /// The first step that can compute it: all that it reads comes before.
    fn step(&self, e: &Ex) -> Option<usize> {
        let mut step = 0;
        e.clone().hold(&mut |name| {
            if let At::Step(s, _) = self.at(name) {
                step = step.max(s + 1);
            }
            Some((0, 0))
        })?;
        Some(step)
    }
    /// The expression as this step reads it.
    fn change(&mut self, e: &mut Ex, step: usize) -> Option<()> {
        e.hold(&mut |name| match self.at(name) {
            At::Step(s, i) => Some((step - 1 - s, i)),
            // no place has this number, so it reads as missing
            At::Nowhere => Some((0, usize::MAX)),
            At::Doc => {
                self.reads += 1;
                let i = self.read.iter().position(|n| **n == *name).unwrap_or_else(|| {
                    self.read.push(name.into());
                    self.read.len() - 1
                });
                Some((FIELD, i))
            }
        })
    }
    fn project(&mut self, p: &Proj, steps: &mut Vec<Vec<Ex>>) -> Option<()> {
        let mut known = if p.includes() { vec![] } else { self.known.clone() };
        for (name, what) in p.top()? {
            let at = match what {
                Top::Keep => self.at(name),
                Top::Drop => At::Nowhere,
                Top::Compute(e) => {
                    let mut e = e.clone();
                    let step = self.step(&e)?.max(self.from);
                    self.change(&mut e, step)?;
                    if step == steps.len() {
                        steps.push(vec![]);
                    }
                    steps[step].push(e);
                    At::Step(step, steps[step].len() - 1)
                }
            };
            match known.iter_mut().find(|x| *x.0 == *name) {
                Some(x) => x.1 = at,
                None => known.push((name.into(), at)),
            }
        }
        self.known = known;
        self.open &= !p.includes();
        (steps.iter().map(Vec::len).sum::<usize>() <= MOST).then_some(())
    }
}

impl Fast {
    /// For stages that begin with a $group or a $facet of them, or with projections and that after them.
    pub fn new(stages: &[Stage]) -> Option<Fast> {
        let n = before(stages)?;
        let group = |s: &Stage| if let Stage::Group(k, a) = s { Some((k.clone(), a.clone())) } else { None };
        let mut groups = match &stages[n] {
            Stage::Facet(f) => f.iter().map(|x| group(x.1.first()?)).collect::<Option<Vec<_>>>()?,
            s => vec![group(s)?],
        };
        let mut names = Names { known: vec![], open: true, read: vec![], reads: 0, from: 0 };
        let (mut steps, mut tests) = (vec![], vec![]);
        for s in &stages[..n] {
            match s {
                Stage::Project(p) => names.project(p, &mut steps)?,
                Stage::Match(m) => {
                    tests.push((steps.len(), Test::new(m, &mut names, steps.len())?));
                    names.from = steps.len();
                }
                _ => return None,
            }
        }
        let last = steps.len();
        for (key, accs) in &mut groups {
            names.change(key.ex_mut(), last)?;
            for a in accs {
                // these look at the document themselves
                if a.op == acc::Op::Js || !a.sort.is_empty() {
                    return None;
                }
                names.change(&mut a.arg, last)?;
            }
        }
        // without documents to save, looking for a field twice is as fast as holding it
        let whole = if tests.is_empty() { Whole::new(names.read.len(), &steps, &groups) } else { None };
        let saves = n > 0 || names.reads > 2 * names.read.len() || whole.as_ref().is_some_and(Whole::works);
        (saves && names.read.len() <= MOST).then_some(Fast { names: names.read, steps, tests, groups, whole })
    }
    /// Gives the number of each group stage, the key and what the accumulators read to `f`. False: this document has to go
    /// the usual way, which also finds the error if there is one, as `f` has not been called then.
    /// What whole numbers are enough for goes to `known`: as `Whole::each` gives it.
    pub fn each(&self, doc: &[u8], f: &mut Taker, known: &mut Given) -> Res<bool> {
        if self.names.len() > FEW {
            return self.from(doc, &mut vec![V::missing(); self.names.len()], f, known);
        }
        self.from(doc, &mut [const { V::missing() }; FEW], f, known)
    }
    #[inline(always)]
    fn from<'a>(&'a self, doc: &'a [u8], found: &'a mut [V<'a>], f: &mut Taker, known: &mut Given) -> Res<bool> {
        let mut left = self.names.len();
        let mut fields = iter(doc);
        while left > 0
            && let Some(e) = fields.next()
        {
            // the first one counts if a name is there twice
            if let Some(i) = self.names.iter().position(|n| **n == *e.key)
                && found[i].t == MISSING
            {
                found[i] = V::of(e);
                left -= 1;
            }
        }
        if let Some(w) = &self.whole
            && w.each(found, known)?
        {
            return Ok(true);
        }
        self.step((&self.steps, &self.tests), &Ctx::holding(&Held { first: found, v: &[], up: None }), f)
    }
    fn step<'a>(&'a self, (steps, mut tests): (&'a [Vec<Ex>], &'a [(usize, Test)]), c: &Ctx<'a>, f: &mut Taker) -> Res<bool> {
        while let Some(((n, t), rest)) = tests.split_first()
            && *n == self.steps.len() - steps.len()
        {
            match t.holds(c) {
                Ok(true) => tests = rest,
                Ok(false) => return work::check().map(|_| true),
                Err(_) => return Ok(false),
            }
        }
        let Some((step, rest)) = steps.split_first() else {
            for (i, (key, _)) in self.groups.iter().enumerate() {
                match key.of(c) {
                    Ok(key) => f(i, key, c)?,
                    Err(_) if i == 0 => return Ok(false),
                    Err(e) => return Err(e),
                }
            }
            return Ok(true);
        };
        let Some(up) = c.held() else { return Ok(false) };
        // pipelines with filters have many steps of a single value
        match step.len() {
            0 | 1 => self.onward((step, rest, tests), c, up, &mut [V::missing()], f),
            2..=FEW => self.onward((step, rest, tests), c, up, &mut [const { V::missing() }; FEW], f),
            n => self.onward((step, rest, tests), c, up, &mut vec![V::missing(); n], f),
        }
    }
    /// Makes one step and then the others. `made`: room for its values.
    #[inline(always)]
    fn onward<'a>(&'a self, (step, rest, tests): (&'a [Ex], &'a [Vec<Ex>], &'a [(usize, Test)]), c: &Ctx<'a>, up: &'a Held<'a>, made: &mut [V<'a>], f: &mut Taker) -> Res<bool> {
        Ok(make(step, c, made)? && self.step((rest, tests), &Ctx::holding(&Held { first: up.first, v: made, up: Some(up) }), f)?)
    }
}
/// Works out the values of a step. False: the document has to go the usual way.
#[inline]
fn make<'a>(step: &'a [Ex], c: &Ctx<'a>, to: &mut [V<'a>]) -> Res<bool> {
    work::spend(1 + 4 * step.len())?;
    let mut size = 0;
    for (e, to) in step.iter().zip(to) {
        let Ok(v) = e.eval(c) else { return Ok(false) };
        size += v.b.len();
        if size > LARGE || matches!(v.t, DOC | ARRAY) && deeper(&v.b, MADE / 2) {
            return Ok(false);
        }
        *to = v;
    }
    Ok(true)
}
