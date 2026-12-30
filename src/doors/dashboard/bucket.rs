//! The settings of a bucket and its uploads that have not ended, for the page "Files". piece 11
use super::stored::may_read;
use crate::base::err::*;
use crate::commands::cmd::{Server, Session};
use std::sync::Arc;

/// `body.do` says what. `by`: the name of the user.
pub(super) fn manage(srv: &Arc<Server>, sess: &mut Session, _by: &str, body: &[u8], _: &mut Vec<u8>) -> Res<()> {
    may_read(srv, sess, body)?;
    bad("This is still to come.")
}
