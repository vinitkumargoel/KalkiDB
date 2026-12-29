//! $bucket: a $group with a key that says between which boundaries a value lies.
use crate::base::err::*;
use crate::language::{acc::AccDef, acc_parse::accs, expr::{self}};
use crate::types::{bson::*, show};
use crate::language::args::{computed, constant};
use crate::pipeline::{groups::Key, stage::Stage};

pub(in crate::pipeline) fn bucket(e: &El) -> Res<Stage> {
    if e.t != DOC {
        return err(40201, format!("Argument to $bucket stage must be an object, but found type: {}.", type_name(e.t)));
    }
    let plain = |x: &El| show::json(&El { key: b"", ..*x });
    let (mut by, mut bounds, mut default) = (None, None::<Vec<V>>, None::<V>);
    let mut out = vec![AccDef::count("count")];
    for x in iter(e.v) {
        match key_str(x.key)? {
            "groupBy" => {
                if !computed(&x) {
                    return err(40202, format!("The $bucket 'groupBy' field must be defined as a $-prefixed path or an expression, but found: {}.", plain(&x)));
                }
                by = Some(expr::parse(&x)?);
            }
            "boundaries" => bounds = Some(boundaries(&x)?),
            "default" => match constant(&x)? {
                Some(v) => default = Some(as_default(&x, v)),
                None => return err(40195, format!("The $bucket 'default' field must be a constant expression, but found: {}.", plain(&x))),
            },
            "output" if x.t != DOC => return err(40196, format!("The $bucket 'output' field must be an object, but found type: {}.", type_name(x.t))),
            "output" => {
                if get(x.v, b"_id").is_some() {
                    return err(15948, "a group's _id may only be specified once");
                }
                out = accs(x.v)?;
            }
            k => return err(40197, format!("Unrecognized option to $bucket: {k}.")),
        }
    }
    let (Some(by), Some(bounds)) = (by, bounds) else { return err(40198, "$bucket requires 'groupBy' and 'boundaries' to be specified.") };
    if let (Some(d), [low, .., high]) = (&default, &bounds[..])
        && d.el().cmp(&low.el()).is_ge()
        && d.el().cmp(&high.el()).is_lt()
    {
        return err(40199, "The $bucket 'default' field must be less than the lowest boundary or greater than or equal to the highest boundary.");
    }
    Ok(Stage::Group(Key::Bucket(by, bounds, default), out))
}
/// MongoDB hands the default on in a form that turns code into text and wraps the lowest and highest value.
pub(in crate::pipeline) fn as_default(given: &El, v: V<'static>) -> V<'static> {
    match given.t {
        CODE => V::new(STR, given.v),
        MINKEY | MAXKEY => {
            let mut d = vec![];
            let a = d.begin();
            d.raw(given.t, b"", b"");
            d.end(a);
            V::new(DOC, &d)
        }
        _ => v,
    }
}
pub(in crate::pipeline) fn boundaries(e: &El) -> Res<Vec<V<'static>>> {
    if e.t != ARRAY {
        return err(40200, format!("The $bucket 'boundaries' field must be an array, but found type: {}.", type_name(e.t)));
    }
    let mut v: Vec<V> = vec![];
    for x in iter(e.v) {
        match constant(&x)? {
            Some(c) if !x.as_str().is_some_and(|s| s.starts_with("$$")) => v.push(c),
            _ => return err(40191, format!("The $bucket 'boundaries' field must be an array of constant values, but found value: {}.", show::json(&El { key: b"", ..x }))),
        }
    }
    if v.len() < 2 {
        return err(40192, format!("The $bucket 'boundaries' field must have at least 2 values, but found {} value(s).", v.len()));
    }
    for (i, w) in v.windows(2).enumerate() {
        let (a, b) = (w[0].el(), w[1].el());
        if class(a.t) != class(b.t) {
            return err(40193, format!("All values in the the 'boundaries' option to $bucket must have the same type. Found conflicting types {} and {}.", type_name(a.t), type_name(b.t)));
        }
        if a.cmp(&b).is_ge() {
            return err(40194, format!("The 'boundaries' option to $bucket must be sorted, but elements {i} and {} are not in ascending order ({} is not less than {}).", i + 1, show::json(&a), show::json(&b)));
        }
    }
    Ok(v)
}
