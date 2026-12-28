# Helpers in a08 (router, across, afar, guard, flow)
- router::send_all / answers (src/router.rs:641) - send commands to several shards at once
- router::command (src/router.rs:683) - run a command as a client of the router, whole reply
- router::copy / pass_on (src/router.rs:582, 601) - forward command fields / shard reply without server-only fields
- router::repeat (src/router.rs:560) - retry on stale route / lost primary until mesh::PATIENCE
- router::put_common (src/router.rs:239) - clock + $db
- router::begun (src/router.rs:2007) - hand-made document framing; bson begin()/end() already do it
- across::transient (src/across.rs:298) - must the whole transaction be rerun?
- afar::session (src/afar.rs:195) - Session for the server's own commands
- afar::listed / indexes (src/afar.rs:84, 92) - one collection's listCollections entry / index specs, local or remote
- afar::write (src/afar.rs:172) - insert/update, returns n and first write error
- flow::batch (src/flow.rs:413) - documents of a reply's cursor.firstBatch (re-done in ~20 places)
# Private re-implementations of generic jobs
- writeErrors element -> Err: router.rs:1752, router.rs:2120, afar.rs:179
- maxTimeMS from work::left(): router.rs:593, 1326, 1570, across.rs:289
- `mesh::srv().unwrap().mesh.as_ref().unwrap()` / `srv.mesh.as_ref().unwrap()` (34 sites): an accessor would do
- random UUID v4 for lsid: router.rs:1939 (random_bytes + version bits)
- retry loops with sleep: router.rs:560, 1919, 2329; flow.rs:198
- snapshot-level readConcern gets atClusterTime (afterClusterTime dropped): router.rs:206-214, across.rs:90-99
