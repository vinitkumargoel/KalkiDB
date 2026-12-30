//! $facet over columns. All its pipelines take in the same rows, part after part, so that each document is the same to all of them.
use crate::base::err::*;
use crate::engine::exec::Cursor;
use crate::language::{acc::AccDef, query::Path};
use crate::storage::cols;
use crate::pipeline::{env::Env, gather::{Feed, Rows}, groups::{Groups, Key}, pipe::{Op, Pipe, Work, most}, stage::Stage, stages::unwind::Unwind};
use super::{Intake, Takes, Wants, able, read, wants};

/// How many documents a $sort may be asked for. With more there is little that need not be read.
const TOP: usize = 1000;

/// Reads for all pipelines, if each begins with a stage that columns do for.
pub(super) fn by_columns(cu: &mut Cursor, names: &[(String, Vec<Stage>)], pipes: &mut [Pipe], env: &mut Env) -> Res<()> {
    // (an index that stands in for the documents has null for missing fields)
    if cu.fills() || !able(cu, env.run) {
        return Ok(());
    }
    let mut all = Wants { any_order: true, sure: true, more: pipes.len().min(8) - 1, ..Default::default() };
    for (_, stages) in names {
        let Some(w) = needs(cu, stages) else { return Ok(()) };
        all.any_order &= w.any_order;
        all.sure &= w.sure;
        all.says += &w.says;
        all.names.extend(w.names);
    }
    all.names.sort();
    all.names.dedup();
    if all.names.is_empty() {
        return Ok(());
    }
    let parts = pipes.iter_mut().zip(names).map(|(p, (_, stages))| part(cu, stages, p)).collect::<Option<_>>();
    let Some(parts) = parts else { return Ok(()) };
    let mut all_parts = Parts { parts, rows: 0 };
    match read(cu, all, &mut all_parts, env)? {
        Some(true) => all_parts.parts.into_iter().try_for_each(|p| if let Part::Group(i) = p { i.end() } else { Ok(()) })?,
        Some(false) => {
            for (p, (_, stages)) in pipes.iter_mut().zip(names) {
                for o in &mut p.ops {
                    o.mem.set(0)?;
                }
                *p = Pipe::new(stages.clone());
                if env.run.on_disk && env.reader().is_none() {
                    p.may_spill();
                }
            }
        }
        None => {}
    }
    Ok(())
}
/// How a pipeline begins.
enum Head<'a> {
    /// A $group, and the list that is unwound before it.
    Group(&'a Key, &'a [AccDef], Option<&'a str>),
    Count,
    /// A $sort of which only so many documents are wanted.
    Top(&'a [(Path, bool)], usize),
}
fn head(stages: &[Stage]) -> Option<Head<'_>> {
    Some(match stages {
        [Stage::Group(k, a), ..] => Head::Group(k, a, None),
        [Stage::Unwind(Unwind { path, index: None, keep: false, .. }), Stage::Group(k, a), ..] => Head::Group(k, a, Some(&path.s)),
        [Stage::Count(_), ..] => Head::Count,
        // (a document with arrays in two of the fields is an error, and the columns only tell that there are none in the first)
        [Stage::Sort(by), rest @ ..] if (1..=TOP).contains(&most(rest)) && by.iter().skip(1).filter(|b| b.0.s != "_id").count() < 2 => Head::Top(by, most(rest)),
        _ => return None,
    })
}
fn needs(cu: &Cursor, stages: &[Stage]) -> Option<Wants> {
    Some(match head(stages)? {
        Head::Group(k, a, list) => wants(cu, (k, a), list)?,
        Head::Count => Wants { any_order: true, sure: true, ..Default::default() },
        Head::Top(by, k) => Wants {
            names: vec![by.first()?.0.s.clone()],
            // which of equal documents come first is up to the order that they were read in
            any_order: by.iter().any(|b| b.0.s == "_id"),
            sure: true,
            deep: false,
            more: 0,
            says: format!("{:?}{k}", by.iter().map(|b| (&b.0.s, b.1)).collect::<Vec<_>>()),
        },
    })
}
/// What takes in the rows for one of the pipelines.
enum Part<'a> {
    Group(Intake<'a>),
    Count(&'a mut i64),
    Top { pipe: &'a mut Pipe, path: &'a str, down: bool, most: usize },
}
fn part<'a>(cu: &Cursor, stages: &'a [Stage], pipe: &'a mut Pipe) -> Option<Part<'a>> {
    Some(match head(stages)? {
        Head::Group(k, a, list) => {
            let Op { w: Work::Groups(g), mem, .. } = &mut pipe.ops[list.is_some() as usize] else { return None };
            Part::Group(Intake::new(cu, (k, a), None, list, Some(g).filter(|g: &&mut Groups| g.list.is_empty())?, mem))
        }
        Head::Count => {
            let Work::Left(n) = &mut pipe.ops[0].w else { return None };
            Part::Count(n)
        }
        Head::Top(by, most) => Part::Top { path: &by[0].0.s, down: by[0].1, pipe, most },
    })
}
struct Parts<'a> {
    parts: Vec<Part<'a>>,
    rows: usize,
}
/// Rows that are gone through several times.
enum Kept {
    Span(usize, usize),
    List(Vec<u32>),
}
impl Kept {
    fn rows(&self) -> Rows<'_> {
        match self {
            Kept::Span(from, n) => Rows::Span(*from, *n),
            Kept::List(l) => Rows::List(l),
        }
    }
}
impl Takes for Parts<'_> {
    fn rows(&self) -> usize {
        self.rows
    }
    fn take<'d>(&mut self, s: &cols::Store, doc: &dyn Fn(u32) -> Option<&'d [u8]>, feed: &mut Feed) -> Res<bool> {
        let mut all = vec![];
        feed(&mut |rows| {
            self.rows += rows.len();
            all.push(match rows {
                Rows::Span(from, n) => Kept::Span(from, n),
                Rows::List(l) => Kept::List(l.to_vec()),
            });
            Ok(())
        })?;
        for p in &mut self.parts {
            match p {
                Part::Group(i) => {
                    if !i.take(s, doc, &mut |f| all.iter().try_for_each(|r| f(r.rows())))? {
                        return Ok(false);
                    }
                }
                Part::Count(n) => **n += all.iter().map(|r| r.rows().len() as i64).sum::<i64>(),
                Part::Top { pipe, path, down, most } => {
                    let Some(l) = first(s, path, *down, *most, &all) else { return Ok(false) };
                    for r in l {
                        let Some(d) = doc(r) else { return Ok(false) };
                        pipe.feed(d, &mut None)?;
                    }
                }
            }
        }
        Ok(true)
    }
}
/// The rows that may be among the first `most` in the order of a field, in the order they came. None: the column can't tell, or it is too many.
fn first(s: &cols::Store, path: &str, down: bool, most: usize, all: &[Kept]) -> Option<Vec<u32>> {
    let f = s.field(path)?;
    if let Some(v) = f.reals() {
        // NaN comes before all numbers, and -0 is made the same as 0
        return best(all, down, most, |r| if f64::from_bits(v[r]).is_nan() { i64::MIN } else { order(f64::from_bits(v[r]) + 0.0) });
    }
    if let Some(v) = f.wholes().map(|v| v.0).or_else(|| f.dates().map(|v| v.0)) {
        return best(all, down, most, |r| v[r] as i64);
    }
    let (c, o) = f.sorted()?;
    best(all, down, most, |r| o.of[c[r] as usize] as i64)
}
/// A whole number for each double, in the same order.
fn order(x: f64) -> i64 {
    let b = x.to_bits() as i64;
    b ^ ((b >> 63) as u64 >> 1) as i64
}
/// See `first`. `key` gives numbers in the order of the values.
fn best(all: &[Kept], down: bool, most: usize, key: impl Fn(usize) -> i64) -> Option<Vec<u32>> {
    const FEW: usize = if cfg!(feature = "tiny-segments") { 4 } else { 1024 };
    let limit = all.iter().map(|r| r.rows().len()).sum::<usize>() / 8 + 4 * most + FEW;
    let mut room = 4 * most + FEW;
    // the greatest are wanted
    let key = |r: usize| if down { key(r) } else { !key(r) };
    let (mut l, mut least, mut keys): (Vec<(i64, u32)>, i64, Vec<i64>) = (Vec::with_capacity(room), i64::MIN, vec![]);
    let mut trim = |l: &mut Vec<(i64, u32)>, least: &mut i64| {
        if l.len() > most {
            keys.clear();
            keys.extend(l.iter().map(|x| x.0));
            *least = *keys.select_nth_unstable_by(most - 1, |a, b| b.cmp(a)).1;
            l.retain(|x| x.0 >= *least);
        }
        // so many are the same
        l.len() <= limit
    };
    for rows in all {
        let rows = rows.rows();
        for i in 0..rows.len() {
            let r = rows.at(i);
            let k = key(r);
            if k >= least {
                l.push((k, r as u32));
                if l.len() >= room {
                    if !trim(&mut l, &mut least) {
                        return None;
                    }
                    room = room.max(2 * l.len());
                }
            }
        }
    }
    trim(&mut l, &mut least).then(|| l.into_iter().map(|x| x.1).collect())
}
