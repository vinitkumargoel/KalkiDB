//! Copies: a new card and new blobs, made on the server.
use super::Call;
use super::no::{No, not_here};
use crate::doors::web_server::Answer;
/// PUT with x-amz-copy-source
pub fn copy(_c: &mut Call) -> Result<Answer, No> {
    // piece 09
    Err(not_here("copy copy"))
}
