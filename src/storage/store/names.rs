//! Which names databases and collections may have, and what some of them mean.

/// What the names of the collections that $out is filling begin with, after the database.
pub const TEMP: &str = "tmp.agg_out.";
/// Where a shard notes ranges whose documents are not, or not yet, its own.
pub const RANGES: &str = "config.rangeDeletions";
pub fn valid_db(db: &str) -> bool {
    !db.is_empty() && db.len() <= 63 && !db.contains(['/', '\\', '.', ' ', '"', '\0'])
}
/// Databases of the server's own.
#[inline]
pub fn internal_db(name: &str) -> bool {
    matches!(name, "admin" | "config" | "local")
}
/// Collections that anyone may write to although their names begin with "system.". That of users means something in admin only.
pub fn plain_system(db: &str, name: &str) -> bool {
    name == "system.js" || name == "system.users" && db != "admin"
}
/// What a collection is called on a shard while it is filled, before it takes the name of the one that it replaces.
pub fn filling(name: &str) -> bool {
    name.starts_with("system.resharding.") && crate::base::cluster_part::part() == crate::base::cluster_part::Part::Shard
}
pub fn valid_ns(ns: &str) -> bool {
    let (db, name) = ns.split_once('.').unwrap_or((ns, ""));
    let system = name.starts_with("system.") && name != "system.profile" && !plain_system(db, name) && !filling(name);
    valid_db(db) && !db.contains('$') && !name.is_empty() && !name.starts_with('.') && !name.contains(['$', '\0']) && !system && ns.len() <= 255
}
/// Refuses names no collection may have.
pub(super) fn check_ns(ns: &str) -> Result<(), String> {
    let (db, name) = ns.split_once('.').unwrap_or((ns, ""));
    match () {
        _ if valid_ns(ns) => Ok(()),
        _ if !valid_db(db) || name.is_empty() => Err(format!("Invalid namespace specified '{ns}'")),
        _ if ns.len() > 255 => Err(format!("Fully qualified namespace is too long. Namespace: {ns} Max: 255")),
        _ if name.starts_with("system.") => Err(format!("Invalid system namespace: {ns}")),
        _ => Err(format!("Invalid collection name: {name}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_databases() {
        assert!(["admin", "config", "local"].into_iter().all(internal_db));
        assert!(!["Admin", "", "administrator"].into_iter().any(internal_db));
    }
}
