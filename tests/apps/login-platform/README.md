# A login and access platform on KalkiDB and MongoDB

Accounts, sign-in and permissions for many organizations, run with the same code on both databases: nested groups and roles with allow and deny rules,
sessions, refresh tokens that work once and end their whole family when used twice, two kinds of rate limits, security keys, a hash-chained audit
history, rotating signing keys, and names that are unique whatever their capitals. Around it: database users with random custom roles, SCRAM and
certificate sign-in, and field encryption in the driver. All accounts are made up.

Run on 30 December 2026 with KalkiDB `6b9da90` (ordinary release build), MongoDB 9.0.9 and the Node.js driver 8.0.0.

**All of these are fixed since** except 5, which [limits.md](../../../docs/limits.md#answers-that-differ-on-purpose-or-hardly-ever) explains; `tests/harness/cases/found_round_two.py` keeps them so. The numbers and causes below are from before.

## Found: differences that are not known from the first round

`node repro.js` shows each on both servers, `node repro.js 4` only number 4. The causes in the source come from reading it; no fix was tried.

### Serious

1. **Anybody who reaches the port can move the server's clock a year ahead, without signing in.** Replica sets only. One `ping` or `hello` with a made-up `$clusterTime` is
   enough. From then on every write is dated 364 days in the future, and it stays so after a restart. It moves the oplog, change stream times and `lastWrite`: a change
   stream that starts "from now" by the wall clock got older writes. MongoDB signs these times: strangers' ones are ignored, and those of a user without the right are refused (211).
   KalkiDB sends an empty signature and checks only that the time is less than a year off (`hears` in `src/commands/cmd/admit.rs`, `src/sharding/mesh/clock.rs`).
   What this does to `--backupTo` and restoring to a moment was not tried.
2. **`$merge` and `$out` can write past the validator of a collection where the user may not.** `bypassDocumentValidation` is looked up on the collection that is read, not on the
   one that is written. So a user with that right in one database stored `a: "not a number"` in another database whose validator asks for a number, and who holds the right only on the target is refused.
3. **Every signed-in user can list the sessions of any other user**, without any right: `$listLocalSessions` and `$listSessions` with `users: [{user, db}]` give session ids, the user's hash
   and when they were last active. Only `allUsers: true` asks for a right (`may_run` in `src/commands/cmd/aggregate.rs`). MongoDB answers 13.

### Matters to some applications

4. **A refused upsert or `$lookup` ends the whole transaction.** MongoDB answers 13 and the transaction goes on and commits. In KalkiDB all that follows fails with 251 and `TransientTransactionError`,
   so `withTransaction` tries again. A refused insert, update without upsert, delete or find leaves the transaction open on both. Likely the rights that are checked inside the command, and not before it, count as a failure of the transaction.
5. **No encrypted collections (Queryable Encryption).** `createEncryptedCollection` fails with 6346402, "not supported on standalone", also on a replica set. The older field encryption works, see below.
   `docs/limits.md` doesn't say so. If it stays, it should, and the message should name the real reason.

### Small

6. `$queryStats` asks for `queryStatsRead` whatever the form. MongoDB wants `queryStatsReadTransformed` with `transformIdentifiers`, and both rights without: so KalkiDB shows queries in the clear to users who may not see them, and refuses the hidden form to those who may.
7. `killAllSessionsByPattern` with `users` or `roles` works with `killAnySession` alone; MongoDB also asks for `impersonate`.
8. `rawData: true` works without `performRawDataOperations`, for find, aggregate, count, distinct and insert.
9. `explain` of an update or `findAndModify` with `upsert` needs no right to insert.
10. `find` by a collection's UUID works without `useUUID`, and says to anybody signed in whether a UUID exists (26 or 13).
11. `rolesInfo` shows a role that the user holds only through another role. MongoDB shows only those held directly.
12. `$unionWith` inside a view or a `$lookup` works in a transaction, MongoDB refuses it (263), as both do at the top. The answers are right.
13. `$jsonSchema` with `encrypt: {bsonType: []}` is refused (9), MongoDB takes it.
14. `getMore` in another session of the same user: error 50738 instead of 13.
15. `getParameter` says `clusterAuthMode: "undefined"` with `--keyFile`, and `drop` of a time series lacks `nIndexesWas`.

## What was run

| Program | What it does | Result |
| --- | --- | --- |
| `workload.js` | about 30 operations and 15 reports in a random but fixed order, then every document, index and change event | about 20,000 answers, documents and events in the 3 last runs: the same, but for the order in which an `updateMany` goes |
| `rights.js` | 10 users with random roles inside roles over 3 databases, 75 kinds of commands, transactions, roles that change meanwhile | about 65,000 commands in 3 runs: 2 to 4 and 6 to 12 above |
| `signin.js` | SCRAM-SHA-1, SCRAM-SHA-256 and X.509, with and without TLS, address restrictions, odd passwords, and what open connections, cursors, streams and transactions may do while users change | 14 above; otherwise only known differences |
| `vault.js` | field encryption by hand and by itself, unique and joined encrypted fields, key names, a new master key, a deleted key, and 1,500 schemas over random encrypted values | 5 and 13 above, 3,600 answers the same |
| `names.js` | unique names under 11 collations with capitals, accents, ligatures and scripts, through every kind of write | 10,000 steps: only the order of fields in upserts, and the known text of duplicate key errors |
| `crowd.js` | 32 to 48 people at once, tokens used twice at the same moment, rights taken away while others read, the server killed twice | every rule held on both: no confirmed refresh, user or audit entry lost, no token taken twice, no read after a right was gone |

Until its last runs the permission check in `workload.js` had a mistake that made it fail alike on both; the results above are from after that. The program now names operations that never work.

Looked at, and no fault: a certificate or token of another authority, expired ones, `$audit` and `mayBypassWriteBlocking` from users, roles granted 30 at a time, circles of roles made at the same moment,
passwords in the profile and the log, reading `system.users`, and turning `system.users` over through `$out`, `$merge` or a rename. Other codes for commands with two mistakes at once were not counted.
Not tried: LDAP, Kerberos, OIDC and AWS sign-in, which the free MongoDB server doesn't have either, sets of several members, and sharded clusters.

## Speed

`bench.sh`: 100,000 users, 300,000 sessions, tokens and audit entries each. Each server ran alone, on 2 cores and with 4 GB of memory (a control group; MongoDB's cache 1.5 GB), with the same data and indexes, with
`w: "majority", j: true` for every write. Two Node.js processes with 16 connections each on the other 2 cores; reports with one connection. Each operation ran for 4 seconds in each of 3 rounds, with the order of the servers changed.
The table shows the median round. The last column is the least and the most that KalkiDB was faster, over all pairs of rounds. Machine: 4 virtual cores of a cloud Xeon, 15 GB.

| Operation | MongoDB a second | KalkiDB a second | KalkiDB is | Median ms, MongoDB | KalkiDB | 99th percentile ms, MongoDB | KalkiDB | Range over the rounds |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| load 1.3 million documents with all indexes | 75,376 | 108,802 | 1.44 times as fast |  |  |  |  | 1.38 to 1.58 |
| check a session by its id | 27,310 | 32,980 | 1.21 times as fast | 0.92 | 0.74 | 4.6 | 4.2 | 1.18 to 1.33 |
| find a user by name, any capitals | 23,160 | 32,650 | 1.41 times as fast | 1.1 | 0.75 | 6.4 | 4.6 | 1.22 to 1.89 |
| may this person do that (nested groups) | 1,831 | 10,470 | 5.7 times as fast | 15.1 | 2.8 | 33.9 | 9.2 | 5.30 to 7.80 |
| sessions of one person, newest first | 21,040 | 23,700 | 1.13 times as fast | 1.2 | 0.95 | 7.0 | 6.2 | 0.94 to 1.77 |
| audit page of an organization | 6,351 | 6,595 | 1.04 times as fast | 3.0 | 3.1 | 16.5 | 16.7 | 0.76 to 1.40 |
| rate limit | 11,280 | 30,240 | 2.7 times as fast | 2.5 | 0.84 | 8.6 | 4.0 | 2.02 to 2.90 |
| change a profile | 13,770 | 33,000 | 2.4 times as fast | 2.1 | 0.78 | 8.9 | 3.6 | 1.55 to 2.51 |
| sign in (transaction, 8 writes) | 820 | 1,865 | 2.3 times as fast | 27.0 | 11.5 | 199 | 88.8 | 1.74 to 2.49 |
| refresh a token (transaction) | 3,351 | 7,998 | 2.4 times as fast | 8.3 | 3.4 | 32.2 | 11.8 | 2.01 to 3.12 |
| write 500 audit entries | 177 | 308 | 1.74 times as fast | 174 | 99.7 | 338 | 400 | 1.64 to 2.06 |
| connect and sign in to the database | 961 | 965 | 1.00 times as fast | 30.3 | 30.7 | 67.0 | 70.3 | 0.85 to 1.16 |
| search the audit text | 9,097 | 12,110 | 1.33 times as fast | 2.5 | 1.5 | 15.2 | 13.3 | 1.03 to 1.36 |
| report: open sessions by organization and system | 4.29 | 5.80 | 1.35 times as fast | 232 | 172 | 248 | 182 | 1.34 to 1.42 |
| report: sign-ins from two places in an hour | 0.635 | 1.17 | 1.84 times as fast | 1,570 | 855 | 1,600 | 863 | 1.76 to 2.04 |
| report: check the audit chain | 0.404 | 0.454 | 1.12 times as fast | 2,500 | 2,230 | 2,500 | 2,230 | 1.09 to 1.26 |
| report: mail domains | 10.3 | 15.7 | 1.52 times as fast | 96.5 | 65.8 | 102 | 71.1 | 1.42 to 1.54 |
| report: sign-ins every 6 hours | 7.68 | 182 | 23.7 times as fast | 130 | 5.2 | 132 | 7.4 | 22.73 to 25.58 |

| MB | MongoDB | KalkiDB |
| --- | ---: | ---: |
| own memory, after loading | 1,060 | 91 |
| with mapped files, after loading | 1,150 | 139 |
| disk, after loading | 751 | 396 |
| own memory, at the end | 1,670 | 172 |
| with mapped files, at the end | 1,764 | 879 |
| disk, at the end | 867 | 856 |

- **Nothing was slower in the median round.** Four are too close to call, as their range goes below 1: the audit page, the sessions of one person, connecting, and just above it the text search.
- The clients limit the fast reads (over 20,000 a second), so there the servers may lie further apart. Connecting is mostly the client's own work on the password.
- The slow reports ran only a few times in 4 seconds, so their 99th percentile is little more than the slowest run.
- Writing 500 audit entries at once had a higher 99th percentile on KalkiDB, though more were written.
- The disk was smaller after loading and about equal at the end. "Own memory" leaves out mapped files, which the system can take back.

## Running it

```bash
cargo build --release && pip install cryptography && npm install     # in this folder; Node.js 22
python3 servers.py start             # both servers with users, TLS and a key file, on 28101 and 28102, data in /tmp/login. MongoDB comes from the harness
node repro.js                        # moves KalkiDB's clock (1), so start the servers anew afterwards
node workload.js 1 2500              # seed, steps
node rights.js 1 35                  # seed, seconds
node signin.js 1 400                 # one at a time: its certificate user is shared
node vault.js 1 300                  # needs mongosh_crypt_v1.so from the mongo image: CRYPT_SHARED=<file>
node names.js 1 5000
node crowd.js kalkidb 20 32 kill     # or mongodb
rm bench-results.jsonl; for i in 1 2 3; do ./bench.sh "$PWD/bench-results.jsonl"; done; node numbers.js     # 12 minutes; needs root for the control group
```

`bench-results.jsonl` holds the numbers of all three rounds.
