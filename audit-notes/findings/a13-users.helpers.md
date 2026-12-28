# a13-users: general helpers defined here
- base64 / unbase64 - src/auth.rs:14,24 - standard base64 (also convert_bin.rs:261,275)
- hex - src/hash.rs:91 - lowercase hex (duplicate: txn.rs:733)
- md5, Md5 (incremental, resumable) - src/hash.rs:6,86 - MD5
- sha256 - src/hash.rs:83; xxh64 - :95; crc32c - :131
- absent - src/check.rs:15 - error 40414 "missing but a required field"
- shown(f64) - src/check.rs:217 - number as C's %g
- client - src/check.rs:349 - validates client metadata; once - :417 - duplicate fields
- whole_ms - src/check.rs:293 (private) - integer option with MongoDB's errors
- count - src/shape.rs:69 (private) - non-negative number option
- flag - src/users.rs:433 - boolean-or-number option with TypeMismatch
- listed - src/users.rs:417 - roles as BSON array (cf. store.rs:837 put_roles)
- ranges_valid/limits - src/auth.rs:448,417 - CIDR checks
- err, bad, code_name, code constants - src/err.rs

# Private re-implementations of generic jobs seen
- BSON binary value: auth.rs:301 payload, digest.rs:59 binary (also ejson.rs:366, recent.rs:56)
- uppercase hex: digest.rs:68 (cf. convert_bin::put_hex)
- wrong-type error: check.rs:9, shape.rs:66, users.rs:54, rights.rs:396, auth.rs:419
- UUIDv4 bits: users.rs:216 new_id
- one-field document builder: users.rs:995 (cf. oplog::doc)
