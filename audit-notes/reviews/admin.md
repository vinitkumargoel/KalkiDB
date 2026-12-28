# Review of lane admin

No problems that need a fix. The whole diff `3cbbbc2..HEAD` of the lane's files was read.

## One thing the lane's report leaves unsaid
- src/users.rs:944 (a13-7), reproduced. The refusal undoes the whole update command, as every error in `write_to` does. Before: `updates: [{q: {_id: "admin.boss"}, u: {$set: ..}}, {q: {_id: "zz"}, u: .., upsert: true}]` on admin.system.users gave n 1 and changed boss. Now: code 2, boss unchanged. Fits "all or nothing"; no code change needed, one sentence for the PR.

## Checked
- a13-3: `settled` is still set under the catalog lock, after the rollback, and is never set to false there. 12 fresh `--auth` servers, 12 clients each racing for the first user, half with a save that fails: each time exactly one user was made, a later unsigned createUser was refused, also after a restart. After dropAllUsersFromDatabase the exception stays closed in the running server, as before. `save` gives no error once the change is in the log (traced).
- a13-4: null passes for the first user only without a rights check; a signed-in user without rights still gets 13, a wrong type 14, a bad range 2.
- a13-2: only `made_up` changed; stored credentials are not touched.
- a13-5: the roles are taken before the catalog; answers of rolesInfo unchanged for a user's own and another role.
- a13-7: findAndModify, bulkWrite and $merge refuse these collections already, so the update arm is the only path. `_mergeAuthzCollections` does not go through it.
- a13-1: every removed arm of shape.rs read against `check::kind`, `own` and `statement`: all are answered earlier. The lane's 34,800 combinations were not run again.
- a06-1: collStats, $collStats, $listCatalog, dbStats, listDatabases, listIndexes, validate, dropIndexes, $indexStats compared old against new for plain, capped, view, clustered, time series and absent collections: only the named changes. nindexes of a clustered collection is unchanged. Router and dashboard only pass the numbers on.
- a06-12: a pure move, but for the one line of a06-10.
- About 130 commands compared between the two programs (error texts, scale, profile levels, delete limits, base64, FCV): only the named differences.
- The nine new programs in tests/bugs that go with the lane's server fixes: fixed on the new program, bug on the old one.

## Not run
Unit tests (no cargo), tests/security/first_user.py, a sharded cluster, replica sets under a13-3.
