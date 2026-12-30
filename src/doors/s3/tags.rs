//! Tags: ?tagging of a bucket and of a file. piece 04
use super::no::No;
use super::{Call, buckets};
use crate::doors::web_server::Answer;

pub fn of_bucket(c: &mut Call) -> Result<Answer, No> {
    buckets::usual(c)
}
pub fn of_file(c: &mut Call) -> Result<Answer, No> {
    buckets::of_file(c)
}
