# a07-cluster helpers
General-purpose helpers defined here
- put_majority src/shard.rs:498 - adds writeConcern {w: majority} (moving.rs:395,500 and cluster build w:1 by hand)
- shards_in src/shard.rs:503 - (id, host) pairs from a document's `shards` array; put_shards src/cluster.rs:550 writes them
- no_write_error src/shard.rs:938 - first writeErrors / writeConcernError of a reply as Err
- own_set src/shard.rs:898 - a Set for sending commands to this very server
- put_range src/shard.rs:906 (cf. range() src/cluster.rs:536) - builds _range {key, ranges}
- token_time src/shard.rs:949 - optime from a change stream's postBatchResumeToken
- mesh::good / mesh::failure src/mesh.rs:154,166 - ok:0 reply to Err
- mesh::lost / mesh::deposed src/mesh.rs:146,150 - retryable error code classes (cf. txn.rs:788, cmd.rs:1081,1465)
- Set::ask src/mesh.rs:481 - command at a set's primary with retry loop
- put_clock / put_times / hear / clock src/mesh.rs:49-109 - cluster time
- moving::put src/moving.rs:580 - upsert one document by _id on a Set
- hash_of src/route.rs:68 - MongoDB's hashed index value
- with_id src/cluster.rs:198 - {_id: id}; set/alter/unset src/cluster.rs:165-197 - update/delete writes
- shard::tests::worst src/shard.rs:958 - test harness: in-process shard server with a temp dir

Private re-implementations of generic jobs
- name_of src/cluster.rs:210 - hex (txn::hex, hash.rs:92 and others exist)
- new_uuid src/cluster.rs:204 - UUID v4 bits (also store/repair.rs:89, admin.rs:100, users.rs:218, out.rs:142)
- balance::open src/balance.rs:202 - "HH:MM" parsing; now_ms()/1000 used as seconds at cluster.rs:598, balance.rs:349
- shard::tests::worst src/shard.rs:959 - own temp-dir create/remove
- remove() src/moving.rs:603 - delete one by _id on a Set (counterpart of put)
