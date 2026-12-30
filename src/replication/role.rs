//! The states a member of a replica set can be in.

/// A member's state, with MongoDB's numbers.
#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u8)]
pub enum Role {
    Startup = 0,
    Primary = 1,
    Secondary = 2,
    Recovering = 3,
    Startup2 = 5,
    Unknown = 6,
    Arbiter = 7,
    Down = 8,
    Rollback = 9,
    Removed = 10,
}
impl Role {
    pub fn from(n: i64) -> Role {
        use Role::*;
        [Startup, Primary, Secondary, Recovering, Startup2, Arbiter, Down, Rollback, Removed].into_iter().find(|r| *r as i64 == n).unwrap_or(Unknown)
    }
    /// Does a member in this state have the whole of the set's data, up to some point?
    pub fn whole(self) -> bool {
        matches!(self, Role::Primary | Role::Secondary | Role::Recovering | Role::Rollback)
    }
    pub fn name(self) -> &'static str {
        match self {
            Role::Startup => "STARTUP",
            Role::Primary => "PRIMARY",
            Role::Secondary => "SECONDARY",
            Role::Recovering => "RECOVERING",
            Role::Startup2 => "STARTUP2",
            Role::Unknown => "UNKNOWN",
            Role::Arbiter => "ARBITER",
            Role::Down => "(not reachable/healthy)",
            Role::Rollback => "ROLLBACK",
            Role::Removed => "REMOVED",
        }
    }
}
