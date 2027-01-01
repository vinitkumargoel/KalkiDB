//! What a document has to be before a collection takes it.
use crate::base::err::*;
use crate::language::expr;
use crate::storage::store::Coll;
use crate::types::bson::*;
use std::borrow::Cow;

/// The first name in this value that starts with a dollar.
fn dollar(e: &El) -> Option<String> {
    e.items().find_map(|x| {
        if e.t == DOC && x.key.starts_with(b"$") {
            return Some(String::from_utf8_lossy(x.key).into());
        }
        if matches!(x.t, DOC | ARRAY) { dollar(&x) } else { None }
    })
}
pub fn check_id(e: &El) -> Res<()> {
    match e.t {
        ARRAY | REGEX | UNDEF => err(INVALID_ID_FIELD, format!("The '_id' value cannot be of type {}", type_name(e.t))),
        DOC => match dollar(e) {
            Some(k) => err(DOLLAR_PREFIXED_FIELD_NAME, format!("_id fields may not contain '$'-prefixed fields: {k} is not valid for storage.")),
            None => Ok(()),
        },
        _ => Ok(()),
    }
}
/// What may differ in how documents are taken.
#[derive(Clone, Copy)]
pub struct How {
    /// An empty timestamp stands for the time.
    pub stamp: bool,
    /// Any value may be an _id: a time series has no index on it.
    pub any_id: bool,
}
impl How {
    pub const USUAL: How = How { stamp: true, any_id: false };
    pub const AS_IS: How = How { stamp: false, any_id: false };
    /// For documents that go to this collection, if there is one yet.
    pub fn of(series: bool, stamp: bool) -> How {
        How { stamp: stamp && !series, any_id: series }
    }
    fn check_id(&self, e: &El) -> Res<()> {
        if self.any_id { Ok(()) } else { check_id(e) }
    }
}
/// Is this field an empty timestamp, which gets the time instead?
fn empty(e: &El, stamp: bool) -> bool {
    stamp && e.t == TS && e.v == [0; 8] && e.key != b"_id"
}
/// Can the document be stored just as it came? An error: not at all.
pub fn is_ready(d: &[u8], how: How) -> Res<bool> {
    if d.len() > MAX_DOC {
        return err(BSON_OBJECT_TOO_LARGE, format!("object to insert too large. size in bytes: {}, max size: {MAX_DOC}", d.len()));
    }
    match iter(d).next() {
        Some(e) if e.key == b"_id" && !iter(d).skip(1).any(|e| e.key == b"_id" || empty(&e, how.stamp)) => how.check_id(&e).map(|_| true),
        _ => Ok(false),
    }
}
/// The document as it is stored: with an _id, first, and with the time in place of empty timestamps.
pub fn ready<'d>(d: &'d [u8], how: How, buf: &'d mut Vec<u8>) -> Res<&'d [u8]> {
    match is_ready(d, how)? {
        true => Ok(d),
        false => {
            if iter(d).filter(|e| e.key == b"_id").nth(1).is_some() {
                return bad("can't have multiple _id fields in one document");
            }
            buf.clear();
            let a = buf.begin();
            match get(d, b"_id") {
                Some(id) => {
                    how.check_id(&id)?;
                    buf.el(&id);
                }
                None => buf.raw(OID, b"_id", &new_oid()),
            }
            iter(d).filter(|e| e.key != b"_id").for_each(|e| if empty(&e, how.stamp) { buf.raw(TS, e.key, &expr::stamp()) } else { buf.el(&e) });
            buf.end(a);
            Ok(buf)
        }
    }
}
/// The document as this collection keeps it, after its validator has seen it. `old` is what it replaces.
pub fn fit<'d>(c: &Coll, doc: &'d [u8], old: Option<&[u8]>, unchecked: bool) -> Res<Cow<'d, [u8]>> {
    if !c.is_choosy() {
        return Ok(Cow::Borrowed(doc));
    }
    let o = c.options();
    let doc = match &o.series {
        Some(s) => Cow::Owned(s.arrange(doc, old.is_none())?),
        None => Cow::Borrowed(doc),
    };
    if !unchecked {
        o.admit(&doc, old, &c.ns)?;
    }
    // (or it would push out all others, and still be too large)
    if old.is_none()
        && let Some((size, _)) = c.capped.filter(|(size, _)| doc.len() as i64 > *size)
    {
        return err(DOC_TOO_LARGE_FOR_CAPPED, format!("document is larger than capped size {} > {size}", doc.len()));
    }
    Ok(doc)
}
