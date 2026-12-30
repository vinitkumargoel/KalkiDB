//! Uploads in parts.
use super::Call;
use super::no::{No, not_here};
use crate::doors::web_server::Answer;
/// POST /bucket/key?uploads
pub fn begin(_c: &mut Call) -> Result<Answer, No> {
    // piece 10
    Err(not_here("uploads begin"))
}
/// PUT ?partNumber&uploadId
pub fn part(_c: &mut Call) -> Result<Answer, No> {
    // piece 10
    Err(not_here("uploads part"))
}
/// The same with x-amz-copy-source
pub fn part_copy(_c: &mut Call) -> Result<Answer, No> {
    // piece 10
    Err(not_here("uploads part_copy"))
}
/// POST ?uploadId
pub fn finish(_c: &mut Call) -> Result<Answer, No> {
    // piece 10
    Err(not_here("uploads finish"))
}
/// DELETE ?uploadId
pub fn abort(_c: &mut Call) -> Result<Answer, No> {
    // piece 10
    Err(not_here("uploads abort"))
}
/// GET ?uploadId: the parts so far
pub fn parts(_c: &mut Call) -> Result<Answer, No> {
    // piece 10
    Err(not_here("uploads parts"))
}
/// GET /bucket?uploads
pub fn list(_c: &mut Call) -> Result<Answer, No> {
    // piece 10
    Err(not_here("uploads list"))
}
