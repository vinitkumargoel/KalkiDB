//! Whom the server tells of changes: ?notification of a bucket. piece 07
use super::no::No;
use super::{Call, buckets};
use crate::doors::web_server::Answer;

pub fn of_bucket(c: &mut Call) -> Result<Answer, No> {
    buckets::usual(c)
}
