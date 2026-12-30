//! Tells other programs of files that were stored and deleted.
use super::{Card, Files};

/// See Files::changed. Must not wait: whoever stores a file does. piece 07
pub(super) fn changed(_: &mut Files, _was: Option<&Card>, _now: Option<&Card>) {}
