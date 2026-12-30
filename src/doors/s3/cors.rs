//! What programs in web pages of other addresses may do.
use super::Call;
use super::no::{No, denied};
use crate::doors::web_server::{Answer, Request};

/// OPTIONS: a browser asks before it sends. Nobody has signed this.
pub fn asked(_c: &mut Unsigned) -> Result<Answer, No> {
    // piece 11
    Err(denied("No page of another address may use this bucket."))
}
/// What a request without a signature has: only cors.rs may answer it.
pub struct Unsigned<'a> {
    pub files: crate::doors::files::Files,
    pub bucket: String,
    pub r: &'a Request,
}
/// The headers that let a page read an answer, for one that has an Origin.
pub fn headers(_c: &mut Call) -> String {
    // piece 11
    String::new()
}
