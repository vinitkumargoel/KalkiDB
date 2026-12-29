//! Aggregation pipelines: where the documents come from, and the results as a cursor gives them out.
use crate::base::{err::*, work};
use crate::engine::{exec::{Cursor, Query}, join::{self, Join, State}, search::absent};
use crate::language::{meta, query::M};
use crate::types::{bson::*, show};
use crate::commands::follow::{Tap, Token};
use crate::pipeline::{columns::{Soon, by_columns}, env::Env, memo::fickle, parse::{At, parse}, pipe::{Op, Out, Pipe, feed}, reads::{any_order, deps, ends_only, held_by_index, sorts}, shared::together, stage::Stage};

/// A pipeline being run.
pub struct Agg {
    pub cursor: Option<Cursor>,
    /// Where the documents come from when that is the log.
    tap: Option<Tap>,
    /// The log had no more to give for now.
    pub dry: bool,
    /// The point in the change stream that the client has reached.
    token: Option<Token>,
    /// That of the event which `next` showed and nobody took yet.
    next: Option<Token>,
    input: Vec<u8>, // documents from a source stage
    pub(super) pipe: Pipe,
    aside: bool,
    pub covered: bool,
    /// How many documents the collection has, when that was all it had to know.
    pub counted: Option<i64>,
    /// Its $sort and $limit went before the projections in front of them.
    pub moved: bool,
    pos: usize,
    given: usize,
    done: bool,
    /// Its answer names the cursor before the documents, as MongoDB's does when a shard gave it.
    pub lead: bool,
    /// What is known of each document stays with it.
    pub tells: bool,
}
pub(super) type Source<'s> = dyn FnMut(&str, &El) -> Res<Vec<u8>> + 's;
/// Pipelines inside others have no stages that need the command.
pub(super) fn nothing(_: &str, _: &El) -> Res<Vec<u8>> {
    Ok(vec![])
}
/// How many documents to get ready: every one.
pub(super) const ALL: usize = usize::MAX;
/// How much a change stream reads ahead at once.
pub(super) const STEP: usize = 1 << 20;
/// What a waiting cursor may keep of the memory for its results without a look at how much of it is in use.
pub(super) const KEPT: usize = 64 << 10;
impl Agg {
    /// Runs stages over what comes out of the log.
    pub fn follow(tap: Tap, mut stages: Vec<Stage>) -> Res<Agg> {
        let token = tap.token();
        let part = token.map_or(0, |t| t.fragment);
        match stages.last_mut() {
            Some(Stage::Split(n)) => *n = part,
            _ if part > 0 => return err(CHANGE_STREAM_FATAL_ERROR, "To resume from a split event, the $changeStream pipeline must include a $changeStreamSplitLargeEvent stage"),
            _ => {}
        }
        Ok(Agg { cursor: None, token, next: None, tap: Some(tap), dry: false, input: vec![], aside: false, pipe: Pipe::new(stages), covered: false, counted: None, moved: false, pos: 0, given: 0, done: false, lead: false, tells: false })
    }
    /// Runs more stages after its own.
    pub fn then(mut self, more: Vec<Stage>, env: &mut Env) -> Res<Agg> {
        let mut p = Pipe::new(more);
        if let Some(Op { s: Stage::Step(s), .. }) = p.ops.last_mut() {
            s.open(env)?;
        }
        self.pipe.ops.append(&mut p.ops);
        self.aside = true;
        Ok(self)
    }
    /// Does it go on for ever? With the lookups of a change stream, a batch takes longer.
    pub fn tails(&self) -> bool {
        self.tap.as_ref().is_some_and(Tap::waits)
    }
    pub fn token(&self) -> Option<Token> {
        self.token
    }
    pub fn invalidated(&self) -> bool {
        match &self.tap {
            Some(Tap::Stream(s)) => s.ended,
            Some(Tap::Flow(f)) => f.ended,
            _ => false,
        }
    }
    /// The place where something has to happen before there is more, if it is a change stream.
    pub fn watches(&self) -> Option<(&str, u64)> {
        if let Some(Tap::Stream(s)) = &self.tap { s.watches() } else { None }
    }
    /// Is an empty batch news for the router that waits for it?
    pub fn tells(&mut self, sent: bool) -> bool {
        if let Some(Tap::Stream(s)) = &mut self.tap { s.tells(sent) } else { false }
    }
    /// `from`: the collection's name, or None for a pipeline on the whole database.
    pub fn open(env: &mut Env, from: Option<&str>, mut stages: Vec<Stage>, hint: Option<Vec<u8>>, source: &mut Source) -> Res<Agg> {
        let mut a = Agg { cursor: None, tap: None, dry: false, token: None, next: None, input: vec![], pipe: Pipe::default(), aside: stages.iter().any(Stage::aside), covered: false, counted: None, moved: false, pos: 0, given: 0, done: false, lead: false, tells: false };
        let known = env.join.take();
        if let Some(Stage::Step(s)) = stages.last_mut() {
            s.open(env)?;
        }
        if stages.first().is_some_and(Stage::source) {
            work::chance();
            if let Some(Stage::Source(n, e)) = stages.first() {
                a.input = source(n, &get(e, b"").unwrap_or(El::MISSING))?;
                stages.remove(0);
            }
            if let Some(Stage::Step(s)) = stages.first_mut() {
                s.place(&format!("{}.{}", env.dbname, from.unwrap_or("$cmd.aggregate")));
            }
            a.pipe = Pipe::new(stages);
            return Ok(a);
        }
        let find = |env: &mut Env, n: &str| {
            let ns = format!("{}.{n}", env.dbname);
            crate::sharding::shard::all_here(&ns)?;
            let c = crate::engine::exec::find_any(env.db, env.run, &ns)?;
            if env.run.reads.is_some() {
                let was = c.as_ref().map(|c| State::of(c, env.run)).transpose()?;
                env.run.reads.iter_mut().for_each(|r| join::note(r, (ns.clone(), was.clone())));
            }
            Ok::<_, Err>(c)
        };
        let mut coll = from.map(|n| find(env, n)).transpose()?.flatten();
        let mut asks = asked(&mut stages);
        if let (Some(Stage::Match(m)), Some(n)) = (stages.first(), from) {
            if m.has_text() && coll.as_ref().is_some_and(|c| c.is_view()) {
                return err(17313, "$match with $text is only allowed as the first pipeline stage");
            }
            absent(m, coll.as_ref().filter(|c| !c.is_view()), &format!("{}.{n}", env.dbname))?;
            if m.has_text() && coll.as_ref().is_some_and(|c| c.series) {
                return err(12093200, "$text is unsupported for timeseries collections");
            }
        }
        let mut depth = 0;
        while let Some(v) = coll.as_ref().filter(|c| c.is_view()).and_then(|c| c.options().view.clone()) {
            // what the view shows, then what is asked of it
            depth += 1;
            if depth >= 20 {
                return err(VIEW_DEPTH_LIMIT_EXCEEDED, "View depth too deep or view cycle detected; maximum depth is 20");
            }
            let p = El { t: ARRAY, key: b"", v: &v.pipeline };
            if fickle(p.v) {
                work::vary();
            }
            crate::sharding::shard::reads(env.dbname, &p)?;
            let mut all = parse(&p, &At { db: env.dbname, coll: Some(&v.on) })?;
            all.append(&mut stages);
            stages = all;
            crate::pipeline::optimize::optimize(&mut stages);
            a.aside = stages.iter().any(Stage::aside);
            coll = find(env, &v.on)?;
        }
        // What the query engine can do itself: filter, order, skip and limit.
        asks |= asked(&mut stages);
        let mut q = Query { hint, asks, ..Default::default() };
        let mut f = vec![];
        while let Some(Stage::Match(_)) = stages.first() {
            let Stage::Match(m) = stages.remove(0) else { unreachable!() };
            match m {
                M::And(v) => f.extend(v),
                M::True => {}
                m => f.push(m),
            }
        }
        q.filter = if f.is_empty() { M::True } else { M::And(f) };
        if let Some(Stage::GeoNear(g)) = stages.first_mut() {
            let d = coll.as_ref().map(|c| c.look()).transpose()?;
            let o = coll.as_ref().map(|c| c.options());
            q.filter = g.open(d.as_deref(), o.as_ref().and_then(|o| o.series.as_ref()), &format!("{}.{}", env.dbname, from.unwrap_or("")))?;
            if let Some(Stage::Limit(n)) = stages.get(1) {
                q.limit = *n;
            }
        }
        let Some(c) = coll else {
            if from.is_none() {
                return err(INVALID_NAMESPACE, "{aggregate: 1} is not valid for this pipeline; a collection name is needed");
            }
            a.pipe = Pipe::new(stages);
            return Ok(a);
        };
        // counting everything needs no documents
        if stages.first().is_some_and(Stage::counts)
            && let Some(n) = crate::engine::exec::whole(env.db, &c, &q, env.run)?
        {
            a.counted = Some(n);
            a.input = if n > 0 { stages[0].count(n) } else { vec![] };
            stages.remove(0);
            a.pipe = Pipe::new(stages);
            return Ok(a);
        }
        // With the order first, only the documents that it wants are projected, and an index may give them. An index that could
        // stand in for the documents shows null for missing fields, so what it is asked for must not change then.
        if matches!(q.filter, M::True) && q.hint.is_none() || !held_by_index(&c, deps(&stages, false).or_else(|| crate::pipeline::optimize::wanted(&stages)))? {
            a.moved = crate::pipeline::optimize::order_first(&mut stages);
        }
        if let Some(Stage::Sort(s)) = stages.first() {
            q.sort = s.clone();
            stages.remove(0);
        }
        loop {
            match stages.first() {
                Some(Stage::Skip(n)) if q.limit == 0 => q.skip = q.skip.saturating_add(*n),
                Some(Stage::Limit(n)) => q.limit = if q.limit == 0 { *n } else { q.limit.min(*n) },
                _ => break,
            }
            stages.remove(0);
        }
        // Equalities on computed constants inside $expr can use an index too.
        q.filter = q.filter.with_expr_hints();
        // Only where an index gives the order: without one a $sort would hold all documents, and behind the joins just the few that
        // the $limit wants. The same if it comes to that anyway, so there must be a disk for them.
        if env.run.on_disk
            && q.sort.is_empty()
            && (q.skip, q.limit) == (0, 0)
            && let Some((at, by)) = crate::pipeline::optimize::order_after_joins(&stages)
            && crate::engine::exec::in_order(&c, &q, by, env.run)?
        {
            q.sort = by.clone();
            stages.remove(at);
        }
        q.fields = deps(&stages, false).or_else(|| crate::pipeline::optimize::wanted(&stages));
        if a.moved {
            q.fields = None;
        } else if q.any_order() {
            // MongoDB reads the documents then: an index may only be read in their place where nobody can see it
            q.fields = q.fields.filter(|_| any_order(&stages));
        } else {
            // what an index alone answers has null for missing fields, as in MongoDB
            q.nulls = true;
        }
        a.aside |= sorts(&stages);
        // what `$meta` knows belongs to the document as it was read
        let few = if q.asks == 0 { crate::pipeline::optimize::few(&stages) } else { None };
        a.pipe = Pipe::new(stages);
        // some need no copies
        if a.pipe.ops.iter().find(|o| !matches!(o.s, Stage::Match(_) | Stage::Limit(_) | Stage::Skip(_))).is_some_and(|o| o.fast.is_none()) {
            a.pipe.few = few.map(|p| (p, vec![]));
        }
        // a few of many: the stage gets a random part of the collection in place of all of it
        if let Some(Op { s: Stage::Sample(k), .. }) = a.pipe.ops.first()
            && q.any_order()
            && (q.skip, q.limit, q.asks) == (0, 0, 0)
            && let Some(cu) = Cursor::some(&c, *k, env.run)?
        {
            a.cursor = Some(cu);
            return Ok(a);
        }
        let mut cu = Cursor::joined(env.db, c, q, env.run, known)?;
        if let Some(Op { s: Stage::Group(key, accs), .. }) = a.pipe.ops.first()
            && let Some((path, last)) = ends_only(key, accs)
        {
            cu.leap(&path, last, env.run)?;
        }
        a.covered = matches!(cu.plan.access, crate::engine::plan::Access::Index { covered: true, .. });
        a.cursor = Some(cu);
        Ok(a)
    }
    pub fn leading(self, lead: bool) -> Agg {
        Agg { lead, ..self }
    }
    /// Runs stages on these documents.
    pub fn over(input: Vec<u8>, stages: Vec<Stage>) -> Agg {
        Agg { cursor: None, tap: None, dry: false, token: None, next: None, input, pipe: Pipe::new(stages), aside: true, covered: false, counted: None, moved: false, pos: 0, given: 0, done: false, lead: false, tells: false }
    }
    /// Reads input until at least `want` more documents are ready or all is read.
    fn fill(&mut self, env: &mut Env, want: usize) -> Res<()> {
        let Agg { cursor, tap, pipe, aside, input, .. } = self;
        if env.run.on_disk && !crate::sharding::router::on() {
            pipe.may_spill();
        }
        let target = pipe.out.n.saturating_add(want);
        // a batch is 16 MB at most, so there is no point in holding much more. What a batch leaves stays with the cursor, and
        // streams wait for long, so theirs is filled in small steps.
        let most = if tap.is_some() { STEP } else { MAX_DOC };
        let more = move |o: &Out| o.n < target && (want == ALL || o.buf.len() < most);
        let mut end = true;
        if !input.is_empty() {
            let docs = std::mem::take(input);
            let mut o = 0;
            let mut e = Some(env.again());
            while o < docs.len() {
                let n = rd32(&docs[o..]) as usize;
                if !pipe.feed(&docs[o..o + n], &mut e)? {
                    break;
                }
                o += n;
            }
        }
        if let Some(tap) = tap {
            end = pipe.closed;
            while !end && more(&pipe.out) {
                let mut part = vec![];
                let step = tap.fill(env, &mut part)?;
                let tagged = matches!(tap, Tap::Far(m) if m.tagged());
                let mut o = 0;
                let mut e = Some(env.again());
                while o < part.len() && !pipe.closed {
                    let mut n = rd32(&part[o..]) as usize;
                    if tagged {
                        n += rd32(&part[o + n..]) as usize;
                        meta::give(&part[o..o + n], |d| pipe.feed(d, &mut e))?;
                    } else {
                        pipe.feed(&part[o..o + n], &mut e)?;
                    }
                    o += n;
                }
                match step {
                    crate::commands::follow::Step::More => end = pipe.closed,
                    crate::commands::follow::Step::End => end = true,
                    crate::commands::follow::Step::Dry => {
                        self.dry = true;
                        break;
                    }
                }
            }
        }
        if let Some(cu) = cursor {
            if !pipe.closed
                && pipe.ops.first().is_some_and(|o| o.s.counts())
                && let Some(n) = match cu.tally(env.run)? {
                    Some(n) => Some(n),
                    None => cu.reckon(env.db, env.run)?,
                }
            {
                cu.done = true;
                if n > 0 {
                    // what the first stage would make of them goes to the next
                    let doc = pipe.ops[0].s.count(n);
                    pipe.closed = !feed(&mut pipe.ops[1..], &doc, &mut pipe.out, &mut Some(env.again()))?;
                }
            }
            if !cu.done && !pipe.closed {
                by_columns(cu, pipe, env)?;
            }
            let mut soon = Soon::new(cu, pipe, env.run)?;
            let _place = if cu.done || pipe.closed { None } else { together(cu, pipe, env, &mut soon)? };
            if !*aside {
                loop {
                    cu.each(env.db, env.run, &mut |_, d| Ok(pipe.feed(d, &mut None)? && more(&pipe.out) && !pipe.out.full && !soon.rings()))?;
                    if !soon.rings() || soon.come(cu, pipe, env)? {
                        break;
                    }
                }
                *aside = pipe.out.full;
            }
            if *aside {
                // other collections are read with no lock held on this one
                while !cu.done && !pipe.closed && more(&pipe.out) {
                    if soon.rings() && soon.come(cu, pipe, env)? {
                        break;
                    }
                    let mut part = vec![];
                    let mut n = 0;
                    let told = cu.tells();
                    cu.each(env.db, env.run, &mut |_, d| {
                        part.extend_from_slice(d);
                        if told {
                            meta::keep_apart(&mut part);
                        }
                        n += 1;
                        Ok(n < 256 && part.len() < 1 << 20)
                    })?;
                    let mut o = 0;
                    while o < part.len() {
                        let mut n = rd32(&part[o..]) as usize;
                        if told {
                            n += rd32(&part[o + n..]) as usize;
                        }
                        let mut e = Some(env.again());
                        let one = &part[o..o + n];
                        if !(if told { meta::give(one, |d| pipe.feed(d, &mut e)) } else { pipe.feed(one, &mut e) })? {
                            break;
                        }
                        o += n;
                    }
                }
            }
            end = cu.done || pipe.closed;
        }
        if end {
            let mut e = Some(env.again());
            pipe.finish(&mut e)?;
            self.done = true;
            self.cursor = None;
        }
        Ok(())
    }
    pub(super) fn joins(&mut self) -> Vec<Box<Join>> {
        let mut all = vec![];
        self.pipe.joins(&mut |j| all.push(std::mem::take(j)));
        all
    }
    /// Gives back what the results so far took, before the cursor waits for its client.
    pub fn rest(&mut self) {
        self.pipe.ops.iter().for_each(|o| o.s.rest());
        if self.done {
            self.joins();
        }
        let out = &mut self.pipe.out;
        if out.buf.capacity() > KEPT && self.pos > out.buf.len() / 2 {
            out.buf = out.buf.split_off(self.pos);
            self.pos = 0;
            let _ = out.mem.set(out.buf.len()); // it only gets less
        }
    }
    /// The next result, or None at the end.
    pub fn next(&mut self, env: &mut Env, ahead: usize) -> Res<Option<&[u8]>> {
        self.dry = false;
        self.pipe.out.meta = self.tells;
        while self.pos >= self.pipe.out.buf.len() {
            if self.done || self.dry {
                // the end of the oplog may be the last event's own time, which stands before the event
                self.token = self.tap.as_ref().and_then(Tap::token).max(self.token.take());
                return Ok(None);
            }
            self.pipe.out.buf.clear();
            self.pipe.out.mem.set(0)?;
            self.pos = 0;
            self.fill(env, ahead.clamp(1, ALL - 1))?; // ALL would read on for as long as there is something
        }
        let d = &self.pipe.out.buf[self.pos..];
        let d = &d[..rd32(d) as usize];
        if self.token.is_some() {
            let Some(t) = Token::of(d) else {
                return err(
                    CHANGE_STREAM_FATAL_ERROR,
                    format!(
                        "Encountered an event whose _id field, which contains the resume token, was modified by the pipeline. Modifying the _id field of an event makes it impossible to resume the stream from that point. Only transformations that retain the unmodified _id field are allowed. Found: {}",
                        get(d, b"_id").map_or("no _id".into(), |e| show::json(&e))
                    ),
                );
            };
            self.next = Some(t);
        }
        Ok(Some(d))
    }
    /// What is known of the document that next() gave.
    pub fn known(&self) -> &[u8] {
        let d = &self.pipe.out.buf[self.pos..];
        let m = &d[rd32(d) as usize..];
        let m = &m[..rd32(m) as usize];
        if is_empty(m) { &[] } else { m }
    }
    /// Moves past what next() gave.
    pub fn took(&mut self) {
        // not before: a batch that has no room for the event must not tell the driver to go on after it
        self.token = self.next.take().or(self.token.take());
        self.pos += rd32(&self.pipe.out.buf[self.pos..]) as usize;
        if self.tells {
            self.pos += rd32(&self.pipe.out.buf[self.pos..]) as usize;
        }
        self.given += 1;
    }
    pub fn all(&mut self, env: &mut Env, o: &mut Vec<u8>) -> Res<()> {
        while !self.done {
            self.fill(env, ALL)?;
        }
        *o = std::mem::take(&mut self.pipe.out.buf);
        Ok(())
    }
    /// Gives each result to `f`, which returns false when it wants no more, and lets `$meta` know what it did where the
    /// document was made.
    pub fn run(&mut self, env: &mut Env, f: &mut dyn FnMut(&[u8], &mut Env) -> Res<bool>) -> Res<()> {
        self.pipe.out.meta = true;
        loop {
            if !self.done {
                self.fill(env, 1000)?;
            }
            let given = std::mem::take(&mut self.pipe.out.buf);
            let mut rest = &given[..];
            while !rest.is_empty() {
                let n = rd32(rest) as usize;
                let (one, more) = rest.split_at(n + rd32(&rest[n..]) as usize);
                if !meta::give(one, |d| f(d, env))? {
                    return Ok(());
                }
                rest = more;
            }
            self.pipe.out.mem.set(0)?;
            if self.done {
                return Ok(());
            }
        }
    }
    /// True when nothing is left to give.
    pub fn finished(&self) -> bool {
        self.done && self.pos >= self.pipe.out.buf.len()
    }
}
/// Takes out the stages that only say what `$meta` asks for, and gives that.
pub(super) fn asked(stages: &mut Vec<Stage>) -> u8 {
    let mut all = 0;
    stages.retain(|s| {
        let asks = if let Stage::Step(s) = s { s.asks() } else { 0 };
        all |= asks;
        asks == 0
    });
    all
}
