//! How many files a bucket has and how much they are, and how much it may have.
use super::{Card, Files, OBJECTS};
use crate::base::err::*;
use crate::types::bson::*;

/// What is in a bucket.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct Numbers {
    pub files: u64,
    pub bytes: u64,
}
impl Files {
    /// piece 09: this reads all cards of the bucket each time.
    pub fn numbers(&mut self, bucket: &str) -> Res<Numbers> {
        let stages = [
            doc(|o| o.doc("$match", &doc(|o| o.str("b", bucket)))),
            doc(|o| {
                o.doc(
                    "$group",
                    &doc(|o| {
                        o.i32("_id", 1);
                        o.doc("files", &doc(|o| o.i64("$sum", 1)));
                        o.doc("bytes", &doc(|o| o.str("$sum", "$n")));
                    }),
                )
            }),
        ];
        let r = self.ask(|o| {
            o.str("aggregate", OBJECTS);
            o.raw(ARRAY, b"pipeline", &V::array(stages.into_iter().map(|s| V::own(DOC, s))).b);
            o.doc("cursor", EMPTY);
        })?;
        let all = get(opt_doc(&r, "cursor"), b"firstBatch").and_then(|b| b.items().next().map(|d| d.v.to_vec())).unwrap_or(EMPTY.to_vec());
        let n = |k| opt_int(&all, k, 0).max(0) as u64;
        Ok(Numbers { files: n("files"), bytes: n("bytes") })
    }
}
/// Is there room for this file in its bucket? An error: no. piece 09
pub(super) fn fits(_: &mut Files, _: &Card) -> Res<()> {
    Ok(())
}
/// See Files::changed. piece 09
pub(super) fn changed(_: &mut Files, _was: Option<&Card>, _now: Option<&Card>) {}
