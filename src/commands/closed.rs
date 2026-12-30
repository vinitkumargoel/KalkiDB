//! The database of the stored files. doors/files keeps it; here is only who may do what with it, because nobody else may write there: a
//! card that someone changes or deletes by hand would leave its content without a name, and one that someone makes would name none.
use crate::commands::rights::On;

/// The database that the cards of files are in.
pub const FILES: &str = "kalkidb_files";
/// Why others may not change it, and what to do instead.
pub const WHY: &str = "The database kalkidb_files belongs to file storage, and only the server itself changes it. Store and delete files with S3's protocol or on the dashboard's page \"Files\", \
    and bring them back from a backup of the server with kalkidb restore: a dump does not hold what is in them";

/// Does this change the database of the files? What is not known to leave it as it is counts as a change.
pub fn is_closed(on: &On, act: &str) -> bool {
    let (On::Ns(db, _) | On::Db(db)) = on else { return false };
    *db == FILES && !reads(act)
}
fn reads(act: &str) -> bool {
    let looks = matches!(
        act,
        "find"
            | "changeStream"
            | "collStats"
            | "dbHash"
            | "dbStats"
            | "getDatabaseVersion"
            | "getShardVersion"
            | "indexStats"
            | "listCollections"
            | "listIndexes"
            | "listSearchIndexes"
            | "performRawDataOperations"
            | "storageDetails"
            | "validate"
    );
    let tends = matches!(act, "compact" | "killAnyCursor" | "killCursors" | "planCacheIndexFilter" | "planCacheRead" | "planCacheWrite");
    // users and roles of a database are not in it
    let people = matches!(
        act,
        "changeCustomData"
            | "changeOwnCustomData"
            | "changeOwnPassword"
            | "changePassword"
            | "createRole"
            | "createUser"
            | "dropRole"
            | "dropUser"
            | "grantRole"
            | "revokeRole"
            | "setAuthenticationRestriction"
            | "viewRole"
            | "viewUser"
    );
    looks || tends || people
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::people::privileges::ACTIONS;
    #[test]
    fn whatever_changes_it_is_closed() {
        let open: Vec<_> = ACTIONS.iter().filter(|a| reads(a)).collect();
        assert!(
            open.len() > 25
                && !open
                    .iter()
                    .any(|a| ["insert", "update", "remove", "drop", "create", "convert", "rename", "bypass", "import", "collMod"].iter().any(|w| a.starts_with(w)) && !a.ends_with("User") && !a.ends_with("Role")),
            "{open:?}"
        );
        assert!(is_closed(&On::Ns(FILES, "objects"), "insert") && is_closed(&On::Db(FILES), "dropDatabase") && !is_closed(&On::Ns("app", "x"), "insert") && !is_closed(&On::Cluster, "fsync"));
    }
}
