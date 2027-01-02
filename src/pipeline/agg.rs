//! Aggregation pipelines: where the documents come from, and the results as a cursor gives them out.
use crate::base::{err::*, work};
use crate::engine::{exec::{Cursor, Query}, join::{self, Join, State}, search::absent};
use crate::language::{meta, query::M};
use crate::storage::store::Coll;
use crate::types::{bson::*, show};
use std::{cell::Cell, sync::Arc, time::{Duration, Instant}};
use crate::pipeline::{columns::{Soon, by_columns}, elsewhere::all_whole, env::Env, feed::{Fed, Feed}, memo::fickle, parse::{At, LATE_TEXT, parse}, pipe::{Op, Out, Pipe, feed}, reads::{any_order, deps, ends_only, held_by_index, sorts}, shared::together, stage::Stage, stages::{geonear::{self, GeoNear}, sample::Sample, split::Split}, token::Token};

/// A pipeline being run.
pub struct Agg {
    pub cursor: Option<Cursor>,
    /// Where the documents come from when that is no collection here.
    feed: Option<Box<dyn Feed>>,
    /// The log had no more to give for now.
    pub dry: bool,
    /// When the running command began to read from there.
    since: Option<Instant>,
    /// How long it may do so.
    turn: Duration,
    /// It stopped because its turn was over. There may be more at once.
    pub more: bool,
    /// The point in the change stream that the client has reached.
    token: Option<Token>,
    /// That of the event which `next` showed and nobody took yet.
    next: Option<Token>,
    /// What went wrong behind the events that are ready, which come first: who never gets them is never told that they are there, and each new
    /// stream from in front of them fails in the same way.
    failed: Option<Err>,
    /// Documents from a source stage.
    input: Arc<Vec<u8>>,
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
/// How long a change stream reads in one turn. Most of what it reads may be of no concern to it, and others wait for the thread.
const TURN: Duration = Duration::from_millis(20);
/// Where streams have read for longer than `OFTEN` of the last `LATELY`, each gets a shorter turn: with many that have much to read, the other
/// clients of the thread would wait for all of them.
const SHORT: Duration = Duration::from_millis(1);
const OFTEN: Duration = Duration::from_millis(40);
const LATELY: Duration = Duration::from_millis(200);
thread_local! {
    /// Since when, and how long streams have read on this thread since then.
    static READ: Cell<(Option<Instant>, Duration)> = const { Cell::new((None, Duration::ZERO)) };
}
/// What a feed gives at once should not take longer than this: whoever asked may take the server for dead.
const LONG: Duration = Duration::from_secs(4);
/// How long a stream may read now.
fn turn() -> Duration {
    let (since, all) = READ.get();
    if since.is_some_and(|s| s.elapsed() < LATELY) && all > OFTEN { SHORT } else { TURN }
}
fn have_read(n: Duration) {
    let (since, all) = READ.get();
    READ.set(match since {
        Some(s) if s.elapsed() < LATELY => (since, all + n),
        // what was too much still counts for a while
        _ => (Some(Instant::now()), all.saturating_sub(OFTEN).min(OFTEN) + n),
    });
}
/// What a waiting cursor may keep of the memory for its results without a look at how much of it is in use.
pub(super) const KEPT: usize = 64 << 10;
impl Agg {
    /// These stages, with nothing to read.
    fn new(stages: Vec<Stage>) -> Agg {
        Agg { cursor: None, feed: None, dry: false, since: None, turn: TURN, more: false, token: None, next: None, failed: None, input: Arc::default(), pipe: Pipe::new(stages), aside: false, covered: false, counted: None, moved: false, pos: 0, given: 0, done: false, lead: false, tells: false }
    }
    /// Runs stages over what comes from there.
    pub fn follow(feed: Box<dyn Feed>, mut stages: Vec<Stage>) -> Res<Agg> {
        let token = feed.token();
        let part = token.map_or(0, |t| t.fragment);
        match stages.last_mut().and_then(Stage::step_mut::<Split>) {
            Some(s) => s.skip = part,
            _ if part > 0 && !feed.splits() => return err(CHANGE_STREAM_FATAL_ERROR, "To resume from a split event, the $changeStream pipeline must include a $changeStreamSplitLargeEvent stage"),
            _ => {}
        }
        Ok(Agg { token, feed: Some(feed), ..Agg::new(stages) })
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
        self.feed.as_ref().is_some_and(|f| f.waits())
    }
    pub fn token(&self) -> Option<Token> {
        self.token
    }
    pub fn invalidated(&self) -> bool {
        self.feed.as_ref().is_some_and(|f| f.ended())
    }
    /// The place where something has to happen before there is more, if it is a change stream.
    pub fn watches(&self) -> Option<(&str, u64)> {
        self.feed.as_ref()?.watches()
    }
    /// Is an empty batch news for the router that waits for it?
    pub fn tells(&mut self, sent: bool) -> bool {
        self.feed.as_mut().is_some_and(|f| f.tells(sent))
    }
    /// `from`: the collection's name, or None for a pipeline on the whole database.
    pub fn open(env: &mut Env, from: Option<&str>, mut stages: Vec<Stage>, hint: Option<Vec<u8>>, source: &mut Source) -> Res<Agg> {
        let known = env.join.take();
        if let Some(Stage::Step(s)) = stages.last_mut() {
            s.open(env)?;
        }
        if stages.first().is_some_and(Stage::source) {
            return Agg::sourced(env, from, stages, source);
        }
        let mut asks = asked(&mut stages);
        let coll = stored(env, from, &mut stages)?;
        let mut aside = stages.iter().any(Stage::aside);
        asks |= asked(&mut stages);
        let mut q = Query { hint, asks, filter: filter(&mut stages), ..Default::default() };
        // What takes long is asked of a copy, when the collection is no longer locked. An index may still find candidates for it.
        if let Some(late) = q.filter.take_slow() {
            stages.insert(0, Stage::Match(late));
            aside = true;
        }
        if let Some(g) = stages.first_mut().and_then(Stage::step_mut::<GeoNear>) {
            let d = coll.as_ref().map(|c| c.look()).transpose()?;
            let o = coll.as_ref().map(|c| c.options());
            let near = g.look_for(d.as_deref(), o.as_ref().and_then(|o| o.series.as_ref()), &format!("{}.{}", env.dbname, from.unwrap_or("")))?;
            // a shard's own filter came before, for documents that belong to another by now
            let ours = std::mem::replace(&mut q.filter, M::True);
            q.filter = M::And(near.conjuncts().iter().chain(ours.conjuncts()).cloned().collect());
            if let Some(Stage::Limit(n)) = stages.get(1) {
                q.limit = *n;
            }
        }
        let Some(c) = coll else {
            if from.is_none() {
                return err(INVALID_NAMESPACE, "{aggregate: 1} is not valid for this pipeline; a collection name is needed");
            }
            return Ok(Agg { aside, ..Agg::new(stages) });
        };
        // counting everything needs no documents
        if stages.first().is_some_and(Stage::counts)
            && let Some(n) = crate::engine::exec::count_unfiltered(env.db, &c, &q, env.run)?
        {
            let input = if n > 0 { stages[0].count(n) } else { vec![] };
            stages.remove(0);
            return Ok(Agg { counted: Some(n), input: Arc::new(input), aside, ..Agg::new(stages) });
        }
        let moved = order(env, &c, &mut stages, &mut q)?;
        reads(&stages, &mut q, moved);
        let largest = c.look()?.largest;
        aside |= sorts(&stages) || stages.iter().any(|s| s.is_long(largest));
        // what `$meta` knows belongs to the document as it was read
        let few = if q.asks == 0 { crate::pipeline::optimize::few(&stages) } else { None };
        let mut a = Agg { aside, moved, ..Agg::new(stages) };
        // some need no copies
        if a.pipe.ops.iter().find(|o| !matches!(o.s, Stage::Match(_) | Stage::Limit(_) | Stage::Skip(_))).is_some_and(|o| o.fast.is_none()) {
            a.pipe.few = few.map(|p| (p, vec![]));
        }
        a.read(env, c, q, known)?;
        Ok(a)
    }
    /// Opens a pipeline whose first stage makes its own documents.
    fn sourced(env: &Env, from: Option<&str>, mut stages: Vec<Stage>, source: &mut Source) -> Res<Agg> {
        work::chance();
        let aside = stages.iter().any(Stage::aside);
        let mut input = vec![];
        if let Some(Stage::Source(n, e)) = stages.first() {
            input = source(n, &get(e, b"").unwrap_or(El::MISSING))?;
            stages.remove(0);
        }
        if let Some(Stage::Step(s)) = stages.first_mut() {
            s.place(&format!("{}.{}", env.dbname, from.unwrap_or("$cmd.aggregate")));
        }
        Ok(Agg { input: Arc::new(input), aside, ..Agg::new(stages) })
    }
    /// Opens the cursor that gives the stages their documents.
    fn read(&mut self, env: &mut Env, c: Arc<Coll>, q: Query, known: Option<&mut Join>) -> Res<()> {
        // a few of many: the stage gets a random part of the collection in place of all of it
        if let Some(sample) = self.pipe.ops.first_mut().and_then(|o| o.s.step_mut::<Sample>())
            && (sample.drawn.is_none() || matches!(&q.filter, M::True))
            && q.any_order()
            && (q.skip, q.limit, q.asks) == (0, 0, 0)
            && let Some(cu) = Cursor::sample(&c, sample.size, env.run)?
        {
            sample.known = Some(c.look()?.ids.count as u64);
            self.cursor = Some(cu);
            return Ok(());
        }
        let mut cu = Cursor::joined(env.db, c, q, env.run, known)?;
        if let Some(Op { s: Stage::Group(key, accs), .. }) = self.pipe.ops.first()
            && let Some((path, last)) = ends_only(key, accs)
        {
            cu.leap(&path, last, env.run)?;
        }
        self.covered = matches!(cu.plan.access, crate::engine::plan::Access::Index { covered: true, .. });
        self.cursor = Some(cu);
        Ok(())
    }
    pub fn leading(self, lead: bool) -> Agg {
        Agg { lead, ..self }
    }
    /// Runs stages on these documents.
    pub fn over(input: Vec<u8>, stages: Vec<Stage>) -> Agg {
        Agg::over_kept(Arc::new(input), stages)
    }
    /// The same with documents that others read too.
    pub fn over_kept(input: Arc<Vec<u8>>, stages: Vec<Stage>) -> Agg {
        Agg { input, aside: true, ..Agg::new(stages) }
    }
    /// Reads input until at least `want` more documents are ready or all is read.
    fn fill(&mut self, env: &mut Env, want: usize) -> Res<()> {
        // another pipeline's document may be on its way around this one, and what is known of it is not for here
        meta::unknown(|| self.filled(env, want))
    }
    fn filled(&mut self, env: &mut Env, want: usize) -> Res<()> {
        if env.run.on_disk && env.reader().is_none() {
            self.pipe.may_spill();
        }
        // a batch is 16 MB at most, so there is no point in holding much more. What a batch leaves stays with the cursor, and
        // streams wait for long, so theirs is filled in small steps.
        let most = if self.feed.is_some() { STEP } else { MAX_DOC };
        let goal = Goal { docs: self.pipe.out.n.saturating_add(want), bytes: if want == ALL { usize::MAX } else { most } };
        let mut end = true;
        if !self.input.is_empty() {
            let docs = std::mem::take(&mut self.input);
            push(&mut self.pipe, &docs, false, env)?;
        }
        if self.feed.is_some() {
            end = self.fill_from_feed(env, &goal)?;
        }
        if let Some(cu) = &mut self.cursor {
            end = fill_from_collection(cu, &mut self.pipe, &mut self.aside, env, &goal)?;
        }
        if end {
            let mut e = Some(env.again());
            self.pipe.finish(&mut e)?;
            self.done = true;
            self.cursor = None;
        }
        Ok(())
    }
    /// True at the end.
    fn fill_from_feed(&mut self, env: &mut Env, goal: &Goal) -> Res<bool> {
        if self.since.is_none() {
            (self.since, self.turn) = (Some(Instant::now()), turn());
        }
        let most = self.turn;
        let Agg { feed: Some(source), pipe, dry, failed, since: Some(since), .. } = self else { return Ok(true) };
        let mut end = pipe.closed;
        source.want(goal.docs.saturating_sub(pipe.out.n));
        while !end && goal.wants(&pipe.out) {
            let mut part = vec![];
            let begun = since.elapsed();
            let step = match source.fill(env, &mut part).and_then(|s| push(pipe, &part, source.tagged(), env).map(|_| s)) {
                Err(e) if source.waits() && lasts(&e) && !pipe.out.buf.is_empty() => {
                    *failed = Some(e);
                    return Ok(false);
                }
                r => r?,
            };
            if since.elapsed() - begun > LONG {
                source.slow();
            }
            match step {
                Fed::More => {
                    end = pipe.closed;
                    if source.waits() && since.elapsed() > most {
                        break;
                    }
                }
                Fed::End => end = true,
                Fed::Dry => {
                    *dry = true;
                    break;
                }
            }
        }
        Ok(end)
    }
    pub(super) fn joins(&mut self) -> Vec<Box<Join>> {
        let mut all = vec![];
        self.pipe.joins(&mut |j| all.push(std::mem::take(j)));
        all
    }
    /// Gives back what the results so far took, before the cursor waits for its client.
    pub fn rest(&mut self) {
        self.pipe.ops.iter().for_each(|o| o.s.rest());
        if let Some(t) = self.since.take() {
            have_read(t.elapsed());
        }
        if let Some(f) = &mut self.feed {
            f.rest();
        }
        if self.done {
            self.joins();
        }
        let out = &mut self.pipe.out;
        if out.buf.capacity() > KEPT && self.pos > out.buf.len() / 2 {
            out.buf = out.buf.split_off(self.pos);
            self.pos = 0;
            let _ = out.mem.set(out.buf.len()); // it only gets less
        }
        // a stream waits for as long as its client likes, and there can be very many of them
        if let Some(f) = self.feed.as_ref().filter(|f| f.waits()) {
            if out.buf.capacity() > 2 * (out.buf.len() - self.pos) {
                out.buf = out.buf.split_off(self.pos);
                out.buf.shrink_to_fit();
                self.pos = 0;
            }
            let _ = out.mem.set(out.buf.capacity() + f.holds());
        }
    }
    /// What it holds while it waits for its client, if it is a stream.
    pub fn holds(&self) -> usize {
        if self.tails() { self.pipe.out.mem.held() } else { 0 }
    }
    /// The next result, or None at the end.
    pub fn next(&mut self, env: &mut Env, ahead: usize) -> Res<Option<&[u8]>> {
        (self.dry, self.more) = (false, false);
        self.pipe.out.meta = self.tells;
        while self.pos >= self.pipe.out.buf.len() {
            if !self.done && !self.dry && self.tails() && self.since.is_some_and(|t| t.elapsed() > self.turn) {
                (self.dry, self.more) = (true, true);
            }
            if self.done || self.dry {
                // the end of the oplog may be the last event's own time, which stands before the event
                self.token = self.feed.as_ref().and_then(|f| f.token()).max(self.token.take());
                return Ok(None);
            }
            if let Some(e) = self.failed.take() {
                return Err(e);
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
    /// Keeps a failure for the next batch, if it is one that a stream ends with. This one has events that the client has yet to get.
    pub fn keep(&mut self, e: Err) -> Res<()> {
        if !self.tails() || !lasts(&e) {
            return Err(e);
        }
        (self.failed, self.next) = (Some(e), None);
        self.pipe.out.buf.clear();
        self.pos = 0;
        Ok(())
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
/// Would the same go wrong again? Whoever is interrupted, or has to run elsewhere, can go on.
fn lasts(e: &Err) -> bool {
    e.code != OFFLOAD && !matches!(e.code, TIMEOUT | INTERRUPTED | INTERRUPTED_AT_SHUTDOWN | INTERRUPTED_DUE_TO_REPL_STATE_CHANGE | CURSOR_KILLED | NOT_PRIMARY | STEPPED_DOWN)
}
/// How much is to be ready.
struct Goal {
    docs: usize,
    bytes: usize,
}
impl Goal {
    fn wants(&self, o: &Out) -> bool {
        o.n < self.docs && o.buf.len() < self.bytes
    }
}
/// Pushes documents that follow one another into the stages, until those want no more. `tagged`: each is followed by what `$meta` knows of it.
fn push(pipe: &mut Pipe, docs: &[u8], tagged: bool, env: &mut Env) -> Res<()> {
    let mut e = Some(env.again());
    let mut rest = docs;
    while !rest.is_empty() && !pipe.closed {
        // (the length of a damaged document may be anything)
        let size = |at: usize| rest.get(at..at + 4).map(|n| rd32(n) as usize).filter(|n| *n >= 5);
        let n = size(0).and_then(|n| if tagged { size(n).map(|m| n + m) } else { Some(n) });
        let Some((one, more)) = n.and_then(|n| rest.split_at_checked(n)) else { return err(DAMAGED, "a document has a length that can't be right: it is damaged") };
        if tagged { meta::give(one, |d| pipe.feed(d, &mut e))? } else { pipe.feed(one, &mut e)? };
        rest = more;
    }
    Ok(())
}
/// Reads the cursor's collection for the stages. True at the end.
fn fill_from_collection(cu: &mut Cursor, pipe: &mut Pipe, aside: &mut bool, env: &mut Env, goal: &Goal) -> Res<bool> {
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
            cu.each(env.db, env.run, &mut |_, d| Ok(pipe.feed(d, &mut None)? && goal.wants(&pipe.out) && !pipe.out.full && !soon.rings()))?;
            if !soon.rings() || soon.come(cu, pipe, env)? {
                break;
            }
        }
        *aside = pipe.out.full;
    }
    if *aside {
        // other collections are read with no lock held on this one
        while !cu.done && !pipe.closed && goal.wants(&pipe.out) {
            if soon.rings() && soon.come(cu, pipe, env)? {
                break;
            }
            let mut part = vec![];
            let mut n = 0;
            let told = cu.tells();
            cu.each(env.db, env.run, &mut |_, d| {
                pipe.keep(d, &mut part)?;
                if told {
                    meta::keep_apart(&mut part);
                }
                n += 1;
                Ok(n < 256 && part.len() < 1 << 20)
            })?;
            push(pipe, &part, told, env)?;
        }
    }
    Ok(cu.done || pipe.closed)
}
/// The collection of this name, which is noted for a $lookup that may ask again.
fn find(env: &mut Env, name: &str) -> Res<Option<Arc<Coll>>> {
    let ns = format!("{}.{name}", env.dbname);
    env.elsewhere.map_or(Ok(()), |e| e.whole(&ns))?;
    let c = crate::engine::exec::find_any(env.db, env.run, &ns)?;
    if env.run.reads.is_some() {
        let was = c.as_ref().map(|c| State::of(c, env.run)).transpose()?;
        env.run.reads.iter_mut().for_each(|r| join::note(r, (ns.clone(), was.clone())));
    }
    Ok(c)
}
/// How a pipeline that runs for each document begins: with the stages of the views it is on. Gives the name of the collection
/// behind them. None: it reads no collection, or asks what `$meta` knows.
pub(super) fn unfolded(env: &mut Env, from: &str, stages: &mut Vec<Stage>) -> Res<Option<String>> {
    if stages.first().is_some_and(Stage::source) {
        return Ok(None);
    }
    let coll = stored(env, Some(from), stages)?;
    let asks = stages.iter().any(|s| matches!(s, Stage::Step(s) if s.asks() != 0));
    Ok(coll.filter(|_| !asks).map(|c| c.name().to_string()))
}
/// The collection that has the documents. The stages of the views on the way to it go in front of the others.
fn stored(env: &mut Env, from: Option<&str>, stages: &mut Vec<Stage>) -> Res<Option<Arc<Coll>>> {
    let Some(from) = from else { return Ok(None) };
    let mut coll = find(env, from)?;
    let searches = |s: &[Stage]| matches!(s.first(), Some(Stage::Match(m)) if m.has_text());
    let mut on = from.to_string();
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
        all_whole(env, &p)?;
        let mut all = parse(&p, &At { db: env.dbname, coll: Some(&v.on) })?;
        // a view from before these were refused: run as one of several stages, a search would let everything through
        if all.first().is_some_and(Stage::searches) {
            return err(OPTION_NOT_SUPPORTED_ON_VIEW, format!("the view {}.{on} begins with a search, which is not supported in a view definition", env.dbname));
        }
        // each part had these at its beginning, where they have to be in the whole
        if !all.is_empty() && searches(stages) {
            return err(17313, LATE_TEXT);
        }
        all.append(stages);
        geonear::placed(&all)?;
        *stages = all;
        crate::pipeline::optimize::optimize(stages);
        coll = find(env, &v.on)?;
        on = v.on;
    }
    if let Some(Stage::Match(m)) = stages.first() {
        absent(m, coll.as_ref(), &format!("{}.{on}", env.dbname))?;
        if m.has_text() && coll.as_ref().is_some_and(|c| c.series) {
            return err(12093200, "$text is unsupported for timeseries collections");
        }
    }
    Ok(coll)
}
/// Takes out the filters that come first, as one.
fn filter(stages: &mut Vec<Stage>) -> M {
    let mut f = vec![];
    while let Some(Stage::Match(m)) = stages.first_mut() {
        match std::mem::replace(m, M::True) {
            M::And(v) => f.extend(v),
            M::True => {}
            m => f.push(m),
        }
        stages.remove(0);
    }
    if f.is_empty() { M::True } else { M::And(f) }
}
/// Takes out what the query engine can do itself: order, skip and limit. True if the order went in front of other stages for that.
fn order(env: &mut Env, c: &Arc<Coll>, stages: &mut Vec<Stage>, q: &mut Query) -> Res<bool> {
    // With the order first, only the documents that it wants are projected, and an index may give them. An index that could
    // stand in for the documents shows null for missing fields, so what it is asked for must not change then.
    let moves = matches!(q.filter, M::True) && q.hint.is_none() || !held_by_index(c, deps(stages, false).or_else(|| crate::pipeline::optimize::wanted(stages)))?;
    let moved = moves && crate::pipeline::optimize::order_first(stages);
    if let Some(Stage::Sort(s)) = stages.first() {
        q.sort = s.clone();
        stages.remove(0);
    }
    // the same behind a filter that waits until the collection is unlocked, if an index has that order
    if let [Stage::Match(_), Stage::Sort(by), ..] = &stages[..]
        && crate::engine::exec::in_order(c, q, by, env.run)?
    {
        q.sort = by.clone();
        stages.remove(1);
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
    q.filter = std::mem::replace(&mut q.filter, M::True).with_expr_hints();
    // Only where an index gives the order: without one a $sort would hold all documents, and behind the joins just the few that
    // the $limit wants. The same if it comes to that anyway, so there must be a disk for them.
    if env.run.on_disk
        && q.sort.is_empty()
        && (q.skip, q.limit) == (0, 0)
        && let Some((at, by)) = crate::pipeline::optimize::order_after_joins(stages)
        && crate::engine::exec::in_order(c, q, by, env.run)?
    {
        q.sort = by.clone();
        stages.remove(at);
    }
    Ok(moved)
}
/// Tells the query which fields these stages read, if an index may stand in for the documents.
fn reads(stages: &[Stage], q: &mut Query, moved: bool) {
    q.fields = deps(stages, false).or_else(|| crate::pipeline::optimize::wanted(stages));
    if moved {
        q.fields = None;
    } else if q.any_order() {
        // MongoDB reads the documents then: an index may only be read in their place where nobody can see it
        q.fields = q.fields.take().filter(|_| any_order(stages));
    } else {
        // what an index alone answers has null for missing fields, as in MongoDB
        q.nulls = true;
    }
}
