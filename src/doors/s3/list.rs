//! Lists of files.
use super::Call;
use super::no::{No, not_here};
use crate::doors::web_server::Answer;
/// GET /bucket, in both versions (list-type=2)
pub fn files(_c: &mut Call) -> Result<Answer, No> {
    // piece 11
    Err(not_here("list files"))
}
