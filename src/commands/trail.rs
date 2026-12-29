//! The trail of what agents have changed. doors/agents/changes writes it; here is only where it is, because nobody else may write there.
pub const DB: &str = "admin";
/// What agents asked for, and what became of it.
pub const WRITES: &str = "agentWrites";
/// Each changed document as it was before and after.
pub const CHANGES: &str = "agentChanges";

/// Is this one of the collections that hold the trail?
pub fn is_trail(db: &str, coll: &str) -> bool {
    db == DB && matches!(coll, WRITES | CHANGES)
}
