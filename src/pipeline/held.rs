//! Groups documents without making those that the stages in front of a $group would give. One look through a document finds
//! every field that is read, and what $set, $project and $unset compute stays in memory, to be read as often as needed.
use crate::language::{acc::{self, AccDef}, expr::{Ctx, Ex, FIELD, Held}, project::{Proj, Top}};
use crate::pipeline::{groups::Key, stage::Stage, whole::{Given, Whole}};
use crate::types::bson::*;
use crate::base::{err::*, work};

/// Pipelines that hold more at a time go the usual way.
const MOST: usize = 1 << 10;
/// So many need no memory of their own.
const FEW: usize = 16;
/// Larger computed values also go the usual way, which has limits for them.
const LARGE: usize = 1 << 20;

/// Projections, if there are any, and the $group after them or those that begin the pipelines of a $facet, reading what is held instead of documents.
pub struct Fast {
    /// The names of the document's fields that are read.
    names: Vec<Box<[u8]>>,
    /// What the projections compute: first what needs only the document, then what also needs that, and so on. A thousand of them that
    /// set one field after the other make a single step.
    steps: Vec<Vec<Ex>>,
    pub groups: Vec<(Key, Vec<AccDef>)>,
    /// The same for documents where whole numbers are enough.
    whole: Option<Whole>,
}

type Taker<'f> = dyn FnMut(usize, V, &Ctx) -> Res<()> + 'f;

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
                    let step = self.step(&e)?;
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
        let n = stages.iter().position(|s| !matches!(s, Stage::Project(_)))?;
        let group = |s: &Stage| if let Stage::Group(k, a) = s { Some((k.clone(), a.clone())) } else { None };
        let mut groups = match &stages[n] {
            Stage::Facet(f) => f.iter().map(|x| group(x.1.first()?)).collect::<Option<Vec<_>>>()?,
            s => vec![group(s)?],
        };
        let mut names = Names { known: vec![], open: true, read: vec![], reads: 0 };
        let mut steps = vec![];
        for s in &stages[..n] {
            let Stage::Project(p) = s else { return None };
            names.project(p, &mut steps)?;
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
        let whole = Whole::new(names.read.len(), &steps, &groups);
        let saves = n > 0 || names.reads > 2 * names.read.len() || whole.as_ref().is_some_and(Whole::works);
        (saves && names.read.len() <= MOST).then_some(Fast { names: names.read, steps, groups, whole })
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
        self.step(&self.steps, &Ctx::holding(&Held { first: found, v: &[], up: None }), f)
    }
    fn step<'a>(&'a self, steps: &'a [Vec<Ex>], c: &Ctx<'a>, f: &mut Taker) -> Res<bool> {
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
        if step.len() > FEW {
            let mut made = vec![V::missing(); step.len()];
            return Ok(make(step, c, &mut made)? && self.step(rest, &Ctx::holding(&Held { first: up.first, v: &made, up: Some(up) }), f)?);
        }
        let mut made = [const { V::missing() }; FEW];
        Ok(make(step, c, &mut made)? && self.step(rest, &Ctx::holding(&Held { first: up.first, v: &made, up: Some(up) }), f)?)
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
