//! How near two vectors are: $similarityCosine, $similarityDotProduct and $similarityEuclidean.
use crate::bson::*;
use crate::err::*;
use crate::expr::{Ex, parse};
use crate::ops::{Call, Op};
use crate::query::key_str;
use crate::work;

pub const OPS: &[Op] = &[
    Op::own("$similarityCosine", read, |f, a| similar(f, a, |s| {
            let sizes = s.x.sqrt() * s.y.sqrt();
            if sizes == 0.0 { 0.0 } else { s.dot / sizes }
        }, |r| (1.0 + r) / 2.0)).impure(),
    Op::own("$similarityDotProduct", read, |f, a| similar(f, a, |s| s.dot, |r| (1.0 + r) / 2.0)).impure(),
    Op::own("$similarityEuclidean", read, |f, a| similar(f, a, |s| s.apart.sqrt(), |r| 1.0 / (1.0 + r))).impure(),
];

fn read(op: &'static Op, e: &El) -> Res<Ex> {
    let name = op.name;
    let (mut vectors, mut score) = (if e.t == ARRAY { Some(*e) } else { None }, false);
    match e.t {
        ARRAY => {}
        DOC => {
            for x in iter(e.v) {
                match key_str(x.key)? {
                    "vectors" if x.t == ARRAY => vectors = Some(x),
                    "vectors" => return err(10413205, format!("vectors must be an array of expressions, but found {}", type_name(x.t))),
                    "score" if x.t == BOOL => score = x.truthy(),
                    // the type that MongoDB names is that of the whole argument
                    "score" => return err(10413206, "score must be a boolean, but found object"),
                    k => return err(10413207, format!("{name} found an unknown argument: {k}")),
                }
            }
        }
        t => return err(10413208, format!("{name} only supports an object or array as an argument, but found{}", type_name(t))),
    }
    let args: Vec<El> = vectors.iter().flat_map(|v| iter(v.v)).collect();
    if args.len() != 2 {
        return err(10413209, format!("{name} requires exactly two vectors"));
    }
    let args = args.iter().map(parse).collect::<Res<Vec<_>>>()?;
    Ok(Ex::Call(Box::new(Call::with(op, args, score))))
}

/// What the operators need to know of two vectors.
#[derive(Default)]
struct Sums {
    /// Of the squares of each, of the products, and of the squares of the differences.
    x: f64,
    y: f64,
    dot: f64,
    apart: f64,
}
/// A vector as it is stored.
#[derive(Clone, Copy)]
enum Vector<'a> {
    List(El<'a>),
    Floats(&'a [u8]),
    Bytes(&'a [u8]),
    /// Bits, the highest of a byte first, and how many there are.
    Bits(&'a [u8], usize),
    /// Binary data without even the kind of its numbers.
    Nothing,
}
impl<'a> Vector<'a> {
    /// None for a value of another type.
    fn of(e: El<'a>) -> Res<Option<Vector<'a>>> {
        if e.t == ARRAY {
            return Ok(Some(Vector::List(e)));
        }
        if e.t != BIN || e.v[4] != 9 {
            return Ok(None);
        }
        let (kind, unused, b) = match &e.v[5..] {
            [] => return Ok(Some(Vector::Nothing)),
            [_] => return err(10506601, "binData length invalid"),
            [kind, unused, b @ ..] => (*kind, *unused, b),
        };
        if !matches!(kind, 0x27 | 0x03 | 0x10) {
            return err(10506600, "Invalid dType for provided BinData vector. Valid options are 0x10 for PACKED_BIT, 0x03 for INT8, or 0x27 for FLOAT32.");
        }
        if unused > if kind == 0x10 { 7 } else { 0 } {
            return err(10506606, "Padding must be between 0 and 7 for PACKED_BIT vectors, or 0 otherwise");
        }
        Ok(Some(match kind {
            0x27 if b.len() % 4 != 0 => return err(10506602, "BinData vector of type FLOAT32 has a length that is not a multiple of 4"),
            0x27 => Vector::Floats(b),
            0x03 => Vector::Bytes(b),
            _ => Vector::Bits(b, (b.len() * 8).saturating_sub(unused as usize)),
        }))
    }
    fn len(&self) -> usize {
        match self {
            Vector::List(e) => iter(e.v).count(),
            Vector::Floats(b) => b.len() / 4,
            Vector::Bytes(b) => b.len(),
            Vector::Bits(_, n) => *n,
            Vector::Nothing => 0,
        }
    }
    /// The numbers, or None if there is something else in it.
    fn read(&self, o: &mut Vec<f64>) -> Option<()> {
        match self {
            Vector::List(e) => {
                for x in iter(e.v) {
                    o.push(if x.t == BOOL { x.v[0] as f64 } else { Some(x).filter(El::is_num)?.as_f64() });
                }
            }
            Vector::Floats(b) => o.extend(b.chunks_exact(4).map(|c| f32::from_bits(rd32(c)) as f64)),
            Vector::Bytes(b) => o.extend(b.iter().map(|x| *x as i8 as f64)),
            Vector::Bits(b, n) => o.extend((0..*n).map(|i| (b[i / 8] >> (7 - i % 8) & 1) as f64)),
            Vector::Nothing => {}
        }
        Some(())
    }
}
fn similar<'a>(f: &Call, a: &[V<'a>], result: fn(&Sums) -> f64, score: fn(f64) -> f64) -> Res<V<'a>> {
    let name = f.name();
    if a.iter().any(V::is_nullish) {
        return Ok(V::null());
    }
    let mut two = [None, None];
    for (v, o) in a.iter().zip(&mut two) {
        let Some(x) = Vector::of(v.el())? else {
            return err(10413200, format!("Arguments to {name} must be arrays or binData vectors, but found type: {}", type_name(v.t)));
        };
        *o = Some(x);
    }
    let [Some(x), Some(y)] = two else { return Ok(V::null()) };
    let (n, m) = (x.len(), y.len());
    // no payload at all goes only with another such
    let kinds = matches!((x, y), (Vector::Nothing, Vector::Floats(_) | Vector::Bytes(_) | Vector::Bits(..)) | (Vector::Floats(_) | Vector::Bytes(_) | Vector::Bits(..), Vector::Nothing));
    if n != m || kinds {
        let code = match (x, y) {
            (Vector::List(_), _) | (_, Vector::List(_)) => 10413202,
            (Vector::Nothing, _) | (_, Vector::Nothing) => 12325704,
            _ => 12325705,
        };
        return err(code, format!("Arguments to {name} must be the same size, but the first is of size {n} and the second is of size {m}"));
    }
    work::spend(n)?;
    let mut v = Vec::with_capacity(2 * n);
    for (x, which, code) in [(x, "first", 10413203), (y, "second", 10413204)] {
        if x.read(&mut v).is_none() {
            return err(code, format!("All elements in the {which} argument to {name} must be numeric or boolean"));
        }
    }
    let (x, y) = v.split_at(n);
    let mut s = Sums::default();
    for (x, y) in x.iter().zip(y) {
        s.x += x * x;
        s.y += y * y;
        s.dot += x * y;
        s.apart += (x - y) * (x - y);
    }
    let r = result(&s);
    Ok(V::f64(if *f.keep(|| false) { score(r) } else { r }))
}
