//! Groups documents without making those that the stages in front of a $group would give. One look through a document finds
//! every field that is read, and what $set, $project and $unset compute stays in memory, to be read as often as needed.
use crate::language::acc::{self, AccDef};
use crate::pipeline::agg::{Key, Stage};
use crate::types::bson::*;
use crate::base::err::*;
use crate::language::expr::{Ctx, Ex, Held};
use crate::language::project::{Proj, Top};
use crate::pipeline::whole::{Given, Whole};
use crate::base::work;

/// Fields that are held at a time. Pipelines that need more go the usual way.
const MOST: usize = 16;
/// Larger computed values also go the usual way, which has limits for them.
const LARGE: usize = 1 << 20;

/// Projections, if there are any, and the $group after them or those that begin the pipelines of a $facet, reading what is held instead of documents.
pub struct Fast {
    /// The names of the document's fields that are read.
    names: Vec<Box<[u8]>>,
    /// What each projection computes.
    steps: Vec<Vec<Ex>>,
    pub groups: Vec<(Key, Vec<AccDef>)>,
    /// The same for documents where whole numbers are enough.
    whole: Option<Whole>,
}

type Taker<'f> = dyn FnMut(usize, V, &Ctx) -> Res<()> + 'f;

/// Where the value of a field is.
#[derive(Clone, Copy)]
enum At {
    /// Computed by this projection, as this one of its expressions.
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
    /// The expression as it is after so many projections.
    fn change(&mut self, e: &mut Ex, steps: usize) -> Option<()> {
        e.hold(&mut |name| match self.at(name) {
            At::Step(step, i) => Some((steps - 1 - step, i)),
            // no place has this number, so it reads as missing
            At::Nowhere => Some((0, usize::MAX)),
            At::Doc => {
                self.reads += 1;
                let i = self.read.iter().position(|n| **n == *name).unwrap_or_else(|| {
                    self.read.push(name.into());
                    self.read.len() - 1
                });
                Some((steps, i))
            }
        })
    }
    fn project(&mut self, p: &Proj, steps: usize) -> Option<Vec<Ex>> {
        let mut made = vec![];
        let mut known = if p.includes() { vec![] } else { self.known.clone() };
        for (name, what) in p.top()? {
            let at = match what {
                Top::Keep => self.at(name),
                Top::Drop => At::Nowhere,
                Top::Compute(e) => {
                    let mut e = e.clone();
                    self.change(&mut e, steps)?;
                    made.push(e);
                    At::Step(steps, made.len() - 1)
                }
            };
            known.retain(|x| *x.0 != *name);
            known.push((name.into(), at));
        }
        self.known = known;
        self.open &= !p.includes();
        (made.len() <= MOST).then_some(made)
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
            let made = names.project(p, steps.len())?;
            steps.push(made);
        }
        for (key, accs) in &mut groups {
            names.change(key.ex_mut(), n)?;
            for a in accs {
                // these look at the document themselves
                if a.op == acc::Op::Js || !a.sort.is_empty() {
                    return None;
                }
                names.change(&mut a.arg, n)?;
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
        let mut found = [const { V::missing() }; MOST];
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
            && w.each(&found, known)?
        {
            return Ok(true);
        }
        self.step(&self.steps, &Ctx::holding(&Held { v: &found, up: None }), f)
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
        work::spend(1 + 4 * step.len())?;
        let mut made = [const { V::missing() }; MOST];
        for (e, to) in step.iter().zip(&mut made) {
            let Ok(v) = e.eval(c) else { return Ok(false) };
            if v.b.len() > LARGE || matches!(v.t, DOC | ARRAY) && deeper(&v.b, MADE / 2) {
                return Ok(false);
            }
            *to = v;
        }
        self.step(rest, &Ctx::holding(&Held { v: &made, up: c.held() }), f)
    }
}
