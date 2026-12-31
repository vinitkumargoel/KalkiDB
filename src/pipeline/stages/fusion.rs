//! $score, which gives each document a score, and $rankFusion and $scoreFusion, which merge the results of several pipelines
//! into one order. The scores are not part of the documents: see meta.rs.
use crate::types::{bson::*, show};
use crate::pipeline::{agg::Agg, elsewhere::Given, env::Env, parse::{self, At, In, plain_name}, stage::{self, Need, Sink, Stage, Step}, stages::told};
use crate::base::{err::*, work::{self, Mem}};
use crate::language::{args::{choice, fields}, expr::{self, Ctx, Ex, SortSpec}, meta, ops::{self, Call}, sort_key::sort_key};
use std::collections::{HashMap, HashSet};

/// How scores are brought into one range before they are weighed.
#[derive(Clone, Copy, PartialEq)]
enum Scale {
    None,
    Sigmoid,
    MinMax,
}
const SCALES: &[&str] = &["none", "sigmoid", "minMaxScaler"];
impl Scale {
    fn parse(at: &str, d: &[u8]) -> Res<Scale> {
        let name = get(d, b"normalization").and_then(|e| e.as_str()).unwrap_or("none");
        Ok(match choice(&format!("{at}.normalization"), name, SCALES)? {
            "none" => Scale::None,
            "sigmoid" => Scale::Sigmoid,
            _ => Scale::MinMax,
        })
    }
    fn name(self) -> &'static str {
        SCALES[self as usize]
    }
    /// The share of one document. MinMax needs to see them all first.
    fn one(self, x: f64) -> f64 {
        if self == Scale::Sigmoid { 1.0 / (1.0 + (-x).exp()) } else { x }
    }
}
/// Moves numbers into the range from 0 to 1.
fn spread(v: &mut [&mut f64]) {
    let low = v.iter().fold(f64::INFINITY, |m, x| m.min(**x));
    let high = v.iter().fold(f64::NEG_INFINITY, |m, x| m.max(**x));
    v.iter_mut().for_each(|x| **x = if high == low { 0.0 } else { (**x - low) / (high - low) });
}
fn number(v: &V) -> Res<f64> {
    let e = v.el();
    if e.is_num() { Ok(e.as_f64()) } else { err(TYPE, format!("Meta field 'score' requires numeric type, found {}", type_name(e.t))) }
}
/// Writes what `$meta` is to know: the score, and how it came about when that is wanted.
fn tell(o: &mut Vec<u8>, score: f64, detail: bool, write: impl FnOnce(&mut Vec<u8>)) {
    o.f64("score", score);
    if detail {
        let x = o.begin_el(DOC, b"scoreDetails");
        o.f64("value", score);
        write(o);
        o.end(x);
    }
}
fn tells(detail: bool) -> u8 {
    meta::SCORE | if detail { meta::DETAILS } else { 0 }
}
/// An expression as the details show it.
fn text(e: &El) -> String {
    format!("{{ string: {} }}", show::json(e).replace('"', "'"))
}

// ---- $score ----

#[derive(Clone)]
struct Score {
    of: Ex,
    scale: Scale,
    weight: f64,
    /// The expression's text when details are wanted.
    detail: Option<String>,
    /// Documents that wait for the lowest and highest score, each with what is known of it, and their scores.
    held: Vec<u8>,
    raw: Vec<f64>,
}
pub fn score(e: &El) -> Res<Stage> {
    const AT: &str = "$score";
    if e.t != DOC {
        return err(PARSE, format!("The $score stage specification must be an object, found {}", type_name(e.t)));
    }
    fields(AT, e.v, &[("score", "t!"), ("normalization", "s"), ("weight", "ndecimal, int, long, double"), ("scoreDetails", "b")])?;
    let scale = Scale::parse(AT, e.v)?;
    let given = get(e.v, b"weight").filter(El::is_num);
    let weight = given.map_or(1.0, |w| w.as_f64());
    let weight = if weight.is_nan() { 0.0 } else { weight };
    let shown = || show::json(&given.unwrap_or(El::MISSING));
    if weight < 0.0 {
        return bad(format!("BSON field 'weight' value must be >= 0, actual value '{}'", shown()));
    }
    if weight > 1.0 {
        return bad(format!("BSON field 'weight' value must be <= 1, actual value '{}'", shown()));
    }
    let of = get(e.v, b"score").unwrap_or(El::MISSING);
    let detail = get(e.v, b"scoreDetails").is_some_and(|x| x.truthy()).then(|| text(&of));
    let of = expr::parse(&of)?;
    Ok(Stage::of(Score { of, scale, weight, detail, held: vec![], raw: vec![] }))
}
impl Score {
    /// Runs the stages that follow with this score too.
    fn scored<T>(&self, raw: f64, scaled: f64, f: impl FnOnce() -> T) -> T {
        let more = |o: &mut Vec<u8>| {
            tell(o, scaled * self.weight, self.detail.is_some(), |o| {
                o.str("description", "the score calculated from multiplying a weight in the range [0,1] with either a normalized or nonnormalized value:");
                o.f64("rawScore", raw);
                o.str("normalization", self.scale.name());
                o.f64("weight", self.weight);
                o.str("expression", self.detail.as_deref().unwrap_or(""));
                o.raw(ARRAY, b"details", EMPTY);
            })
        };
        meta::also(more, f)
    }
}
impl Step for Score {
    fn tells(&self) -> u8 {
        tells(self.detail.is_some())
    }
    fn copy(&self) -> Box<dyn Step> {
        Box::new(self.clone())
    }
    fn bind(&mut self, vars: &[(String, V<'static>)]) {
        self.of.bind(vars);
    }
    fn each(&mut self, doc: &[u8], mem: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
        let raw = number(&self.of.eval(&Ctx::new(doc))?)?;
        if self.scale != Scale::MinMax {
            return self.scored(raw, self.scale.one(raw), || sink(doc, env));
        }
        let had = self.held.len();
        self.held.extend_from_slice(doc);
        meta::keep_apart(&mut self.held);
        mem.grow((self.held.len() - had + 8) as isize)?;
        self.raw.push(raw);
        Ok(true)
    }
    fn end(&mut self, _: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        let mut scaled = self.raw.clone();
        spread(&mut scaled.iter_mut().collect::<Vec<_>>());
        let mut held = &self.held[..];
        for (raw, x) in self.raw.iter().zip(scaled) {
            let n = rd32(held) as usize;
            let (one, rest) = held.split_at(n + rd32(&held[n..]) as usize);
            if !meta::give(one, |doc| self.scored(*raw, x, || sink(doc, env)))? {
                break;
            }
            held = rest;
        }
        Ok(())
    }
}

// ---- $rankFusion and $scoreFusion ----

#[derive(Clone)]
struct Input {
    name: String,
    weight: f64,
    pipe: Vec<Stage>,
    /// What the documents are ranked by; those alike share a rank.
    sort: Option<SortSpec>,
    far: Option<Box<Given>>,
}
#[derive(Clone)]
struct Fusion {
    /// By place in the order, not by score?
    rank: bool,
    coll: String,
    inputs: Vec<Input>,
    scale: Scale,
    /// Makes one score of those of the pipelines, which are variables with their names.
    combine: Ex,
    /// The text of an expression of the client's own.
    custom: Option<String>,
    detail: bool,
    /// What its documents are to have: none, but it may be asked for without an error.
    tells: u8,
    /// The documents that came in, when this is part of a $facet: the first pipeline runs on them.
    fed: Option<Vec<u8>>,
}
/// What a pipeline says about a document.
struct Got {
    raw: f64,
    rank: i32,
    value: f64,
    /// All documents of the pipeline have the same score, which is then no range to scale.
    even: bool,
    /// Of a score: how it came about. Of a rank: the score there was besides.
    details: Option<V<'static>>,
}
struct Found {
    doc: Vec<u8>,
    got: Vec<Option<Got>>,
}

pub fn parse(name: &str, e: &El, at: &At) -> Res<Stage> {
    if e.t != DOC {
        return err(PARSE, format!("{name} must take a nested object but found: {}", crate::language::args::shown_field(e)));
    }
    let rank = name == "$rankFusion";
    let sub = |d: &[u8], k: &str| get(d, k.as_bytes()).filter(|x| x.t == DOC).map_or(EMPTY.to_vec(), |x| x.v.to_vec());
    fields(name, e.v, &[("input", "o!"), ("combination", "o"), ("scoreDetails", "b")])?;
    let (input, comb) = (sub(e.v, "input"), sub(e.v, "combination"));
    let has_comb = get(e.v, b"combination").is_some_and(|c| c.t == DOC);
    let (in_at, comb_at) = (format!("{name}.input"), format!("{name}.combination"));
    if rank {
        fields(&in_at, &input, &[("pipelines", "o!")])?;
    } else {
        fields(&in_at, &input, &[("normalization", "s!"), ("pipelines", "o!")])?;
    }
    let scale = Scale::parse(&in_at, &input)?;
    if has_comb && rank {
        fields(&comb_at, &comb, &[("weights", "o!")])?;
    } else if has_comb {
        fields(&comb_at, &comb, &[("weights", "o"), ("method", "s"), ("expression", "t")])?;
    }
    let detail = get(e.v, b"scoreDetails").is_some_and(|x| x.truthy());
    let (mut inputs, known) = inputs(name, &sub(&input, "pipelines"), detail, at)?;
    let custom = if rank { None } else { custom(&comb_at, &comb)? };
    weights(name, &sub(&comb, "weights"), &mut inputs)?;
    let combine = match &custom {
        Some(e) => expr::giving(inputs.iter().map(|i| &i.name[..]), || expr::parse(&e.el()))?,
        None => {
            let all = inputs.iter().map(|i| Ex::Path(Some(i.name.clone()), vec![])).collect();
            Ex::Call(Box::new(Call::new(ops::find("$avg").expect("an operator"), all)))
        }
    };
    let custom = custom.map(|e| text(&e.el()));
    Ok(Stage::of(Fusion { rank, coll: at.coll.unwrap_or("").into(), inputs, scale, combine, custom, detail, tells: tells(detail) | known, fed: Some(vec![]) }))
}
/// The pipelines, and what `$meta` may be asked behind them besides scores.
fn inputs(name: &str, d: &[u8], detail: bool, at: &At) -> Res<(Vec<Input>, u8)> {
    let (mut all, mut known) = (vec![], 0);
    let (rank, mut texts, mut late) = (name == "$rankFusion", vec![], false);
    for p in iter(d) {
        let own = key_text(&p)?;
        plain_name(name, own)?;
        parse::short(&p, 7749501)?;
        let ((mut pipe, ends), asked) = meta::asking(|| pipeline(&p, at)).map_err(|e| match e.code {
            TYPE => e.inside("Error parsing $rankFusion/$scoreFusion.input.pipelines"),
            // MongoDB knows of a $sort by $natural that it is wrong only later
            16410 if e.msg.ends_with("given '$natural'.") => check(name, &stages(&p).collect::<Vec<_>>(), false).err().unwrap_or(e),
            _ => e,
        })?;
        let sort = pipe.iter().rev().find_map(|s| if let Stage::Sort(s) = s { Some(s.clone()) } else { None });
        // the score of a text search is that of its pipeline if no stage gives another, and stands in the details of a rank
        let text = pipe.first().map_or(0, Stage::tells) & meta::TEXT;
        let own_score = stages(&p).any(|s| s.key == b"$score");
        let asks = asked | if rank && detail || !rank && !own_score { text } else { 0 };
        // MongoDB adds the others to the first one, and has what that one knows count
        if all.is_empty() {
            known = ends & (meta::TEXT | meta::GEO);
        }
        let behind = pipe.iter().skip(1).any(|s| s.tells() & meta::TEXT != 0 && matches!(s, Stage::Match(_)));
        texts.push(text != 0 || behind);
        late |= behind;
        crate::pipeline::optimize::optimize(&mut pipe);
        told::place(&mut pipe, asks);
        let mut far = stage::far(Some(p));
        far.iter_mut().for_each(|f| f.asks = asks | if rank { 0 } else { meta::SCORE | meta::DETAILS });
        all.push(Input { name: own.into(), weight: 1.0, pipe, sort, far });
    }
    if all.is_empty() {
        return bad("A hybrid scoring stage should be run with at least one pipeline.");
    }
    for (p, text) in iter(d).zip(texts) {
        check(name, &stages(&p).collect::<Vec<_>>(), text)?;
    }
    if late {
        return err(17313, parse::LATE_TEXT);
    }
    Ok((all, known))
}
fn stages<'a>(p: &El<'a>) -> impl Iterator<Item = El<'a>> {
    iter(p.v).filter(|s| s.t == DOC).filter_map(|s| iter(s.v).next())
}
fn pipeline(p: &El, at: &At) -> Res<(Vec<Stage>, u8)> {
    if p.t != ARRAY {
        return err(TYPE, "A pipeline must be an array of objects");
    }
    for (i, s) in stages(p).enumerate() {
        match s.key {
            b"$sort" if s.t != DOC => return err(12559415, "Expected $sort spec value to be an object"),
            b"$search" | b"$vectorSearch" if i > 0 => return err(40602, format!("{} is only valid as the first stage in a pipeline", String::from_utf8_lossy(s.key))),
            _ => {}
        }
    }
    let (v, known) = meta::ending(0, || parse::parse_in(p, at, In::Fusion));
    Ok((v?, known))
}
fn key_text<'a>(e: &El<'a>) -> Res<&'a str> {
    crate::types::bson::key_str(e.key)
}
/// A pipeline may only choose documents, and must put them in an order or give them scores.
/// `text`: it has a text search.
fn check(name: &str, stages: &[El], text: bool) -> Res<()> {
    let rank = name == "$rankFusion";
    let (code, begin) = if rank { (12108700, "$search, $vectorSearch, $geoNear, or have a $sort in the pipeline") } else { (12108710, "$search, $vectorSearch, or have a custom $score in the pipeline") };
    let begin = format!("All input pipelines to the {name} stage must begin with one of {begin}.");
    let (made, wants) = if rank { ("ranked", "$sort") } else { ("scored", "$score") };
    if stages.is_empty() {
        return err(code, format!("{name} input pipeline cannot be empty. {begin}"));
    }
    if stages.iter().any(|s| matches!(s.key, b"$rankFusion" | b"$scoreFusion")) {
        return err(code + 1, format!("{name} input pipeline has a nested hybrid search stage ($rankFusion/$scoreFusion). {begin}"));
    }
    let has = |n: &str| stages.iter().any(|s| s.key == n.as_bytes());
    let near = stages[0].key == b"$geoNear";
    // a search gives its results in order, each with a score
    let search = matches!(stages[0].key, b"$search" | b"$vectorSearch");
    if !has(wants) && !search && !(if rank { near } else { text }) {
        return err(code + 2, format!("Pipeline did not begin with a {made} stage and did not contain an explicit {wants} stage. {begin}"));
    }
    if rank && has("$score") {
        return err(code + 3, "$rankFusion input pipelines must not contain a $score stage.");
    }
    // $geoNear is fine as long as it adds no fields
    let adds = |s: &El| ["distanceField", "includeLocs"].iter().any(|k| s.t == DOC && get(s.v, k.as_bytes()).is_some());
    let plain = |i: usize, s: &El| matches!(s.key, b"$match" | b"$sort" | b"$limit" | b"$skip" | b"$sample" | b"$score") || search && i == 0 || near && i == 0 && !adds(s);
    match stages.iter().enumerate().find(|(i, s)| !plain(*i, s)) {
        Some((_, s)) => err(code + if rank { 4 } else { 3 }, format!("{name} input pipelines must not contain {} because it modifies or transforms the input documents. Only stages that retrieve, limit, or order documents are allowed.", String::from_utf8_lossy(s.key))),
        None => Ok(()),
    }
}
/// The client's own expression that combines the scores.
fn custom(at: &str, comb: &[u8]) -> Res<Option<V<'static>>> {
    let e = get(comb, b"expression").map(|e| V::of(e).owned());
    let method = get(comb, b"method").and_then(|m| m.as_str()).map(|m| choice(&format!("{at}.method"), m, &["avg", "expression"])).transpose()?;
    match method {
        _ if e.is_some() && get(comb, b"weights").is_some() => err(12559407, "combination.expression and combination.weights cannot both be specified"),
        None if e.is_some() => err(10017300, "combination.expression must be specified if and only if combination.method is \"expression\""),
        Some(m) if (m == "expression") != e.is_some() => err(12559406, "combination.expression should only be specified when combination.method has the value \"expression\""),
        _ => Ok(e),
    }
}
fn weights(name: &str, d: &[u8], to: &mut [Input]) -> Res<()> {
    let all: Vec<(&str, El)> = iter(d).map(|w| Ok((key_text(&w)?, w))).collect::<Res<_>>()?;
    let known: HashSet<&str> = to.iter().map(|i| &i.name[..]).collect();
    let wrong: Vec<&str> = all.iter().map(|w| w.0).filter(|w| !known.contains(w)).collect();
    if all.len() > to.len() {
        return err(12559403, format!("{name} input has more weights ({}) than pipelines ({}). If 'combination.weights' is specified, there must be a less or equal number of weights as pipelines, each of which is unique and existing. Possible extraneous specified weights = [{}]", all.len(), to.len(), wrong.join(", ")));
    }
    let mut given = HashMap::new();
    for (n, w) in all.iter().filter(|w| known.contains(w.0)) {
        if !w.is_num() {
            return err(12559404, format!("{name}'s pipeline weight must be numeric, but given non-numeric value for pipeline '{n}'."));
        }
        let x = w.as_f64();
        if x.is_nan() || x < 0.0 {
            return err(12559401, format!("{name}'s pipeline weight must be non-negative, but given {} for pipeline '{n}'.", show::general(x, 6)));
        }
        given.insert(*n, x + 0.0); // not -0
    }
    if wrong.is_empty() {
        for i in to {
            // of pipelines with one name, the first
            i.weight = given.remove(&i.name[..]).unwrap_or(i.weight);
        }
        return Ok(());
    }
    let free: Vec<&str> = to.iter().map(|i| &i.name[..]).filter(|n| !given.contains_key(n)).collect();
    let (mut help, mut size) = (vec![], 0);
    for w in &wrong {
        help.push(suggest(w, &free)?);
        size += help[help.len() - 1].len();
        work::room(size)?;
    }
    err(9967500, format!("${name} stage contained ({}) weight(s) in 'combination.weights' that did not reference valid pipeline names. Suggestions for valid pipeline names: {}", wrong.len(), help.join(", ")))
}
/// The names nearest to one that does not exist.
fn suggest(wrong: &str, names: &[&str]) -> Res<String> {
    let far: Vec<usize> = names
        .iter()
        .map(|n| {
            work::spend(1 + wrong.len().min(100) * n.len().min(100) / 4)?;
            Ok(edits(wrong.as_bytes(), n.as_bytes()))
        })
        .collect::<Res<_>>()?;
    let least = far.iter().min();
    let near: Vec<&str> = names.iter().zip(&far).filter(|x| Some(x.1) == least).map(|x| *x.0).collect();
    Ok(match near[..] {
        [one] => format!("(provided: '{wrong}' -> suggested: '{one}')"),
        _ => format!("(provided: '{wrong}' -> suggestions: [{}])", near.join(", ")),
    })
}
/// How many letters have to be added, dropped or changed to get from one text to the other. Long names are cut.
fn edits(a: &[u8], b: &[u8]) -> usize {
    let (a, b) = (&a[..a.len().min(100)], &b[..b.len().min(100)]);
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut last = std::mem::replace(&mut row[0], i + 1);
        for (j, y) in b.iter().enumerate() {
            let here = (last + (x != y) as usize).min(row[j] + 1).min(row[j + 1] + 1);
            last = std::mem::replace(&mut row[j + 1], here);
        }
    }
    row[b.len()]
}

/// Documents by _id.
#[derive(Default)]
struct All {
    list: Vec<Found>,
    find: HashMap<u64, Vec<u32>>,
}
impl All {
    fn slot(&mut self, doc: &[u8], inputs: usize, mem: &mut Mem) -> Res<&mut Found> {
        let id = get(doc, b"_id").unwrap_or(El::MISSING);
        let same = self.find.entry(id.hash()).or_default();
        let had = same.iter().find(|i| get(&self.list[**i as usize].doc, b"_id").unwrap_or(El::MISSING).same(&id));
        let i = match had {
            Some(i) => *i as usize,
            None => {
                mem.grow((doc.len() + inputs * size_of::<Option<Got>>() + 100) as isize)?;
                same.push(self.list.len() as u32);
                self.list.push(Found { doc: doc.to_vec(), got: (0..inputs).map(|_| None).collect() });
                self.list.len() - 1
            }
        };
        Ok(&mut self.list[i])
    }
}
impl Fusion {
    /// Runs one of the pipelines.
    fn read(&mut self, i: usize, all: &mut All, mem: &mut Mem, env: &mut Env) -> Res<()> {
        let (n, p) = (self.inputs.len(), &self.inputs[i]);
        let mut a = match self.fed.take() {
            Some(d) => Agg::over(d, p.pipe.clone()),
            None if p.far.is_some() => {
                p.far.as_ref().unwrap().open(env, &self.coll)?
            }
            None if env.db.any(&format!("{}.{}", env.dbname, self.coll))?.is_some_and(|c| c.series) => return err(10557301, "$rankFusion and $scoreFusion are unsupported on timeseries collections"),
            None => Agg::open(env, Some(&self.coll), p.pipe.clone(), None, &mut |_, _| Ok(vec![]))?,
        };
        let (mut count, mut rank, mut last) = (0, 0, vec![]);
        a.run(env, &mut |doc, _| {
            count += 1;
            let mut got = Got { raw: 0.0, rank: 0, value: 0.0, even: false, details: None };
            if self.rank {
                let mut k = vec![];
                match &p.sort {
                    Some(s) => sort_key(doc, s, &mut k)?,
                    None => k.extend_from_slice(&i32::to_le_bytes(count)),
                }
                if count == 1 || k != last {
                    (rank, last) = (count, k);
                }
                got.rank = rank;
                got.value = 1.0 / (rank as f64 + 60.0) * p.weight;
                got.details = if self.detail { Some(meta::value("textScore")?).filter(|v| v.t != MISSING) } else { None };
            } else {
                got.raw = number(&meta::value("score")?)?;
                got.value = self.scale.one(got.raw) * p.weight;
                got.details = if self.detail { Some(meta::value("scoreDetails")?).filter(|v| v.t != MISSING) } else { None };
            }
            mem.grow(got.details.as_ref().map_or(0, |d| d.b.len()) as isize)?;
            all.slot(doc, n, mem)?.got[i] = Some(got);
            Ok(true)
        })?;
        if self.scale == Scale::MinMax {
            let mut got: Vec<_> = all.list.iter_mut().filter_map(|f| f.got[i].as_mut()).collect();
            let even = got.windows(2).all(|g| g[0].value == g[1].value);
            got.iter_mut().for_each(|g| g.even = even);
            spread(&mut got.into_iter().map(|g| &mut g.value).collect::<Vec<_>>());
        }
        Ok(())
    }
    /// A document's final score, and what `$meta` is to know.
    fn combined(&self, f: &Found) -> Res<(f64, Vec<u8>)> {
        work::spend(self.inputs.len())?;
        if self.rank {
            let score = f.got.iter().flatten().map(|g| g.value).sum();
            return Ok((score, doc(|o| tell(o, score, self.detail, |o| self.ranks(f, o)))));
        }
        // a pipeline without the document counts as 0, and so does a score below that when another pipeline has the document
        let least = |i: usize, x: fn(&Got) -> f64| match f.got[i].as_ref().map(x) {
            Some(x) if x > 0.0 || f.got.iter().flatten().count() == 1 || x == 0.0 && !f.got.iter().zip(&self.inputs).any(|(g, p)| g.is_some() && p.name < self.inputs[i].name) => V::f64(x),
            _ => V::i32(0),
        };
        let value = |i: usize| if f.got[i].as_ref().is_some_and(|g| g.even) { V::i32(0) } else { least(i, |g| g.value) };
        let values: Vec<_> = self.inputs.iter().enumerate().map(|(i, p)| (&p.name[..], value(i))).collect();
        let score = number(&self.combine.run_with(&f.doc, &values)?)?;
        let meta = doc(|o| tell(o, score, self.detail, |o| {
            o.str("description", "the value calculated by combining the scores (either normalized or raw) across input pipelines from which this document is output from:");
            o.str("normalization", self.scale.name());
            let c = o.begin_el(DOC, b"combination");
            o.str("method", if self.custom.is_some() { "custom expression" } else { "average" });
            if let Some(e) = &self.custom {
                o.str("expression", e);
            }
            o.end(c);
            self.list(o, |i, o| {
                let raw = least(i, |g| g.raw);
                o.raw(raw.t, b"inputPipelineRawScore", &raw.b);
                o.f64("weight", self.inputs[i].weight);
                o.raw(values[i].1.t, b"value", &values[i].1.b);
                if let Some(g) = &f.got[i] {
                    let d = g.details.as_ref().map_or((ARRAY, EMPTY), |d| (d.t, &d.b[..]));
                    o.raw(d.0, b"details", d.1);
                }
            });
        }));
        Ok((score, meta))
    }
    fn ranks(&self, f: &Found, o: &mut Vec<u8>) {
        o.str("description", "value output by reciprocal rank fusion algorithm, computed as sum of (weight * (1 / (60 + rank))) across input pipelines from which this document is output, from:");
        self.list(o, |i, o| match &f.got[i] {
            Some(g) => {
                o.i32("rank", g.rank);
                o.f64("weight", self.inputs[i].weight);
                g.details.iter().for_each(|v| o.raw(v.t, b"value", &v.b));
                o.raw(ARRAY, b"details", EMPTY);
            }
            None => o.str("rank", "NA"),
        });
    }
    /// Details of each pipeline.
    fn list(&self, o: &mut Vec<u8>, one: impl Fn(usize, &mut Vec<u8>)) {
        let a = o.begin_el(ARRAY, b"details");
        let mut all: Vec<_> = self.inputs.iter().enumerate().collect();
        all.sort_by(|a, b| a.1.name.cmp(&b.1.name));
        for (at, (i, p)) in all.into_iter().enumerate() {
            let d = o.begin_el(DOC, &idx(at));
            o.str("inputPipelineName", &p.name);
            one(i, o);
            o.end(d);
        }
        o.end(a);
    }
}
impl Step for Fusion {
    fn tells(&self) -> u8 {
        self.tells
    }
    fn copy(&self) -> Box<dyn Step> {
        Box::new(self.clone())
    }
    fn bind(&mut self, vars: &[(String, V<'static>)]) {
        for i in &mut self.inputs {
            stage::bind(&mut i.pipe, vars);
            i.far.iter_mut().for_each(|f| f.vars.extend(vars.iter().cloned()));
        }
        // the pipelines' own names hide others
        let left: Vec<_> = vars.iter().filter(|v| !self.inputs.iter().any(|i| i.name == v.0)).cloned().collect();
        self.combine.bind(&left);
    }
    fn source(&self) -> bool {
        true
    }
    fn place(&mut self, _: &str) {
        self.fed = None;
    }
    fn aside(&self) -> bool {
        true
    }
    fn needs(&self, at: &At, out: &mut Vec<Need>) {
        self.inputs.iter().for_each(|i| parse::rights(&i.pipe, &At { coll: Some(&self.coll), ..*at }, out));
    }
    fn each(&mut self, doc: &[u8], mem: &mut Mem, _: &mut Sink, _: &mut Option<Env>) -> Res<bool> {
        mem.grow(doc.len() as isize)?;
        self.fed.get_or_insert_default().extend_from_slice(doc);
        Ok(true)
    }
    fn end(&mut self, mem: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        let Some(e) = env else { return Ok(()) };
        let mut all = All::default();
        for i in 0..self.inputs.len() {
            self.read(i, &mut all, mem, e)?;
        }
        let mut v = all.list.iter().map(|f| Ok((self.combined(f)?, &f.doc))).collect::<Res<Vec<_>>>()?;
        mem.grow(v.iter().map(|x| x.0.1.len()).sum::<usize>() as isize)?;
        v.sort_by(|a, b| {
            let ids = || get(a.1, b"_id").unwrap_or(El::MISSING).cmp(&get(b.1, b"_id").unwrap_or(El::MISSING));
            V::f64(b.0.0).el().cmp(&V::f64(a.0.0).el()).then_with(ids)
        });
        for ((_, meta), doc) in v {
            if !meta::with(meta, || sink(doc, env))? {
                break;
            }
        }
        Ok(())
    }
}
