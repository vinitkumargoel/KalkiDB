# Lanes

A finding that touches files of several lanes is done by each lane in its own files. The lane named first in "at" writes the test.

In every lane: these names are used by files of another lane, so they stay until the lead has merged all lanes, even when nothing in your own files calls them any more: `txn::hex` (a re-export since wave 0), `txn::again`, `store::uuid`, `check::shown`, `check::absent`, `explain::doc_of` (a re-export), `explain::{normal, hashes, plan_of, may, explain, explain_of}`, `stage::listed`, `stage::constant`, `net::settled`, `mvcc::only_id`, `ops::fault` and `oplog::doc` (both for good). In general: before you delete, rename or change the signature of anything `pub`, grep all of src/. If a file outside your lane uses it, leave it and list it under "needs from others". Your lane must compile alone on top of wave 0.

Helpers of wave 0: see WAVE0.md. A finding marked `=` is the same work as the one named.

## commands

Owns: agents.rs baton.rs c.rs changes.rs cmd.rs crew.rs embed.rs lock.rs main.rs mcp.rs net.rs spare.rs tls.rs tools.rs turns.rs unread.rs waits.rs web.rs work.rs

Cautions:

- a11-1: `sends` holds places in `self.out`. Before `land()` computes `by` (it is handed to `owe()`), and before the `c.reply(out)` calls and the `drain()` in `look_again()`, copy this connection's entries, in order, to the end of `c.out` and remove them from `sends`. An entry with `wrote` must set `c.wrote`, or an acknowledged write goes out before it is in the files. Don't call `flush()` there: it calls `drain()`, which starts commands. `land()` also runs for connections that close or sleep again: a reply that was already made must still go out before a sleep.
- a11-2: clear `has_written()` before `handle()` and read it once after. It must hold for Done, Owes and Close, and the park for a flush (`c.wait`) stays as it is.
- a11-3: `notify_all` only when `later` was drained, not on every `add()`.
- a01-1: check each cursor against the CURSOR's namespace, not the command's. The owner may always kill. Don't hold the cursor table's lock while the rights are looked up if that code does not today. Name it as a behaviour change.
- a11-6: `Session::new(who, local, met)`. local decides the localhost exception: net by address, web false, afar and embed true. met: net and embed false, web and afar true. net shares `gone` with its Conn. Check web.rs:688 and agents.rs too. Compare field by field.
- a12-4: wave 0 has `embed::renew_rw` and `params::forked()`; your part is the one call in `child()`. Test: a thread holds the read lock while the process forks.
- a22-9: schema.rs (lane values) bounds the details of ONE document. Yours is the sum over writeErrors in one reply: past 16 MB leave errInfo out of further entries, never the entry, its index or its code. Don't touch the details' own format.
- a11-4: a peek that gives bytes or would block is not gone; only 0 bytes is.
- a11-7: after a11-1, -2, -3, as src/net/pool.rs, a child of net.rs. `net::settled` and `net::STACK` stay where others find them. main.rs and work.rs need no edit.
- a14-3: call `stage::listed`; the error text and code must stay the same. `Step::takes_away` is in use.
- cmd.rs is the file most others call into (`cmd::generic`, `known`, `hint`, `open_cursor`, `Kind`, ...): the split re-exports all of them.
- agents.rs, changes.rs, mcp.rs and tools.rs are newer than the audit: nothing to fix there, but they call things in other files. Grep them before you remove anything.

Findings:

- **a01-1** Q5 medium: killCursors checks killAnyCursor on the command's namespace, not the cluster or the cursor's namespace (cmd.rs)
- **a01-6** Q2 medium: cmd.rs (4224 lines, most often changed) holds several separate jobs with clean seams (cmd.rs)
- **a11-1** Q5 medium: Pipelined commands: a later reply can overtake an earlier one, and the earlier one can be dropped (net.rs)
- **a01-10** Q1 low: Small leftovers: Some() matched at once, one-field struct, one-line wrapper (cmd.rs)
- **a01-11** Q4 low: 'Does the pipeline write / is it a change stream' is spelled out repeatedly (cmd.rs)
- **a01-12** Q4 low: common_view repeats the body of await_others; the time-limit error is built in several files (cmd.rs)
- **a01-2** Q5 low: insert into a view can panic if the view is dropped meanwhile (cmd.rs)
- **a01-3** Q5 low: nDocsReturned misses the held-over document when a getMore returns only it (cmd.rs)
- **a01-4** Q4 low: The 30-odd field Cx literal is written out three times (cmd.rs)
- **a01-7** Q1 low: Dead checks in aggregate() (cmd.rs)
- **a01-8** Q1 low: Cur::owned_by has no callers (cmd.rs)
- **a01-9** Q1 low: Doc comments sit on the wrong items or describe code that is gone (cmd.rs)
- **a02-6** Q4 low: UUID BinData encoding ([16,0,0,0,4]) and decoding (v.get(5..21)) are repeated although store::uuid() exists (cmd.rs)
- **a05-8** = a13-11 Q4 low: Two identical hex() functions (cmd.rs)
- **a06-3** Q3 low: hello repeats MAX_WRITES as a literal, and the session timeout is written twice (cmd.rs)
- **a06-8** = a02-5 and a02-6 Q4 low: UUID v4 making and UUID BinData framing are hand-written in many places (cmd.rs)
- **a10-13** Q1 low: txn::again is a bare alias of txn::retriable, next to an unrelated router::again (cmd.rs)
- **a10-9** = a13-11 Q4 low: txn::hex duplicates hash::hex (cmd.rs)
- **a11-12** Q4 low: The dashboard reads its cookie with two copies of the same parsing (web.rs)
- **a11-2** Q5 low: A write re-run by look_again() skips the wrote flag and the lags() wait (net.rs)
- **a11-3** Q5 low: Commands released from `later` when a transaction starts wake only one idle pool thread (net.rs)
- **a11-4** Q5 low: A dashboard command that waits keeps its thread and slot after the browser has gone (web.rs)
- **a11-5** Q5 low: Lock::glance() does not count itself in READING, but its guard's Drop subtracts (lock.rs)
- **a11-6** Q4 low: Session is built field by field in four places (cmd.rs, embed.rs, net.rs, web.rs)
- **a11-7** Q2 low: net.rs mixes the command thread pool with the event loops and server start-up (main.rs, net.rs, pool.rs, work.rs)
- **a11-9** Q3 low: The 16 MiB command-thread stack size is defined three times (embed.rs, web.rs)
- **a12-14** Q1 low: The `told` closure repeats From<Err> for io::Error (embed.rs)
- **a12-4** Q5 low: Two shared RwLocks in params are not made anew in a forked process (embed.rs)
- **a13-10** Q4 low: No constructor for an Err value: 'extra: vec![]' is written out over 40 times (cmd.rs, net.rs)
- **a13-11** Q4 low: Two identical public hex() functions, plus inline copies (cmd.rs)
- **a14-3** Q1 low: Dead code: Step::takes_away, agg::want_doc, stage::listed (cmd.rs)
- **a17-9** Q3 low: The FieldPath hint and name errors are written out in several places (cmd.rs)
- **a22-5** Q4 low: The 'codeName or Location<code>' rule is written twice (cmd.rs)
- **a22-9** Q5 low: Validation error details have no size limit (cmd.rs)

Nothing to do here for:

- a08-7: the helper is mesh::put_left, not work.rs
- a15-1: the new module is a child of explain.rs, main.rs stays as it is
- a06-12: the new module is a child of admin.rs, which re-exports its functions

## admin

Owns: admin.rs analyze.rs auth.rs bulk.rs check.rs expire.rs fail.rs failpoint.rs guard.rs info.rs options.rs own.rs pack.rs params.rs part.rs recent.rs redact.rs rights.rs seen.rs server.rs session.rs shape.rs status.rs upkeep.rs users.rs

Cautions:

- a13-3: keep the catalog locked over restoring users and roles AND setting `settled`; `create_user` tests it under that lock. Never let `settled` go from true to false once a user has been stored: that would open the localhost exception again.
- a13-4: only null is let through. The rights check stays skipped for the first user alone.
- a13-2: this changes the made-up salt for unknown names only. Stored credentials must not change.
- a13-5: take `cx.roles()?` before the catalog lock.
- a13-7: refuse the upsert with an error before anything is written. mongorestore's _mergeAuthzCollections must go on working.
- a13-12: only the encoder. `unbase64` reads stored credentials and stays as lenient as it is.
- a06-1: nindexes of a clustered collection stays 1. See the second opinion; `$indexStats` and analyze.rs stay as they are.
- a13-1: the second opinion lists arms that are alive although the finding calls them dead. When in doubt an arm stays.
- a16-4: use `show::general(x, 6)` at check.rs:199 and in failpoint.rs. `check::shown` itself stays for geokeys.rs until the lead removes it.
- a13-9: use `err::missing` and `err::unknown_field`; they take the whole path. Leave the wrong-type helpers. a13-10: convert only lines you touch anyway.
- a22-9: `schema::details` keeps its signature and bounds itself, so options.rs probably needs nothing.
- a06-12: profiler only, as src/admin/profile.rs with a re-export; index commands stay.

Findings:

- **a02-5** Q4 low: Random version-4 UUIDs are built by hand in seven places (users.rs)
- **a02-6** Q4 low: UUID BinData encoding ([16,0,0,0,4]) and decoding (v.get(5..21)) are repeated although store::uuid() exists (admin.rs, seen.rs)
- **a03-14** Q4 low: getrusage is wrapped in three places (recent.rs, status.rs)
- **a06-1** Q5 low: collStats, dbStats and $listCatalog report an _id_ index that clustered and time series collections do not have (admin.rs)
- **a06-10** Q5 low: profile with a level above 2 and slowms still creates system.profile (admin.rs)
- **a06-12** Q2 low: admin.rs is 2400 lines doing several jobs; profiler and index commands have clean seams (admin.rs, bulk.rs, recent.rs)
- **a06-2** Q5 low: filemd5 panics on a chunk whose BinData subtype 2 payload is shorter than 4 bytes (upkeep.rs)
- **a06-3** Q3 low: hello repeats MAX_WRITES as a literal, and the session timeout is written twice (admin.rs)
- **a06-4** Q1 low: dbStats tests cx.name == "collStats", which is never true there; scale is read three ways (admin.rs)
- **a06-5** Q1 low: Dead abortTransaction/commitTransaction arm in admin::nothing (admin.rs)
- **a06-6** Q1 low: Doc comment of admin::source names the wrong stages (admin.rs)
- **a06-8** = a02-5 and a02-6 Q4 low: UUID v4 making and UUID BinData framing are hand-written in many places (admin.rs, seen.rs, users.rs)
- **a06-9** Q4 low: unbuilt() formats a UUID with dashes itself instead of options::shown_uuid (admin.rs)
- **a07-10** = a02-5 (and a13-11 for name_of) Q4 low: Version-4 UUID generation is written out in many places (admin.rs, users.rs)
- **a08-8** = a07-12 Q4 low: Reading a cursor reply's batch is spelled out in some twenty places (analyze.rs)
- **a09-11** = a02-6 Q4 low: Writing a subtype-0 binary field is hand-rolled in many places (auth.rs, recent.rs, upkeep.rs)
- **a10-10** = a02-6 Q4 low: The lsid {id, uid} document is built by hand in several places (admin.rs, seen.rs)
- **a12-10** Q3 low: The feature compatibility version is a bare "9.0" in several places (admin.rs, params.rs, server.rs, status.rs, users.rs)
- **a12-11** Q4 low: 'Is this an internal database?' is spelled out about eighteen times (options.rs, seen.rs, status.rs)
- **a12-12** = a03-14 Q4 low: getrusage is wrapped in unsafe three times (recent.rs, server.rs, status.rs)
- **a12-13** Q1 low: Doc comments left behind on the wrong items (server.rs)
- **a12-15** Q1 low: failpoint mode() loops over pairs of identical strings (failpoint.rs)
- **a12-2** Q5 low: The startup warning list grows without end inside an application (server.rs)
- **a12-3** Q5 low: $planCacheStats treats an $and and an $or over the same parts as one kind of query (seen.rs)
- **a12-4** Q5 low: Two shared RwLocks in params are not made anew in a forked process (params.rs)
- **a12-9** Q3 low: The list of sign-in mechanisms is written out three times (auth.rs, params.rs, status.rs)
- **a13-1** Q1 low: Much of shape::wants is unreachable: check.rs answers those options first (shape.rs)
- **a13-10** Q4 low: No constructor for an Err value: 'extra: vec![]' is written out over 40 times (fail.rs, failpoint.rs, guard.rs, users.rs)
- **a13-12** Q4 low: Two base64 codecs (auth.rs)
- **a13-2** Q5 low: Made-up SCRAM salts let a client tell unknown user names from real ones (auth.rs)
- **a13-3** Q5 low: A failed save of the first user still ends the localhost bypass (users.rs)
- **a13-4** Q5 low: First createUser rejects authenticationRestrictions: null that other calls accept (users.rs)
- **a13-5** Q5 low: rolesInfo reads the catalog lock twice at once (users.rs)
- **a13-7** Q5 low: upsert on admin.system.users/system.roles is silently ignored (users.rs)
- **a13-9** Q3 low: IDL errors (missing field, wrong type, unknown field) are spelled out by hand in dozens of places (auth.rs, bulk.rs, check.rs, options.rs, rights.rs, server.rs, session.rs, shape.rs, users.rs)
- **a15-7** = a12-11 Q3 low: The list of internal databases admin/local/config is repeated in many files (options.rs, seen.rs, status.rs)
- **a16-4** Q4 low: Two implementations of C's %g number format that disagree (check.rs, failpoint.rs)
- **a22-9** Q5 low: Validation error details have no size limit (options.rs)

Nothing to do here for:

- a15-1: explain.rs re-exports normal()
- a09-8: repl.rs re-exports its commands

## storage

Owns: backup.rs btree.rs geokeys.rs ids.rs index.rs log.rs log/salvage.rs log/shrink.rs mvcc.rs rebuild.rs replay.rs restore.rs saved.rs spec.rs store.rs store/repair.rs

Cautions:

- a02-1 (lost deletes): test `c.drop` after EVERY `c.write()` in `clean()`, not once per segment. If set: drop the collection lock FIRST, then look in the catalog (rename holds the collection and waits for the catalog; the other order deadlocks). If the catalog has a collection with this id, return Ok(false); if not, go on as today. Return before `live` is judged and before `retire`/`release`. Copies made so far do no harm. The fix has to hold for `live == 0` and for a replica set, where a segment is retired whatever is live. Needs the tiny-segments build; test alone and with `repl`.
- a02-2: there are TWO places that move the Data: `store.rs move_to()` and `replay.rs Applier::catalog()` (a secondary applying the rename while a query there builds `by_id`). Both have to drop an unfinished `by_id`; move_to also unfinished entries of `idx`. In replay.rs don't touch `idx`: the applier builds those itself, one after another, and one that is dropped would be missing on this member for good. Do it before `mem::take`, under the lock that is held. The builder must end with a clear error and not touch the new collection.
- a02-3: return None from `insert_together` when `by_id` is there and not done. Nothing else in that function changes; it runs with the log's group half open.
- a03-2: reset `entries` where the slot is taken into use or cut, and recount it for the segment that is cut in the middle. It is a number in memory; the files stay as they are.
- a03-5: skip only numbers >= SLOTS. Everything with a valid number is treated as today, empty ones too.
- a03-1: `shaped()` in `behind()`; `rec()` is a hot path and stays.
- a05-1: two parts. In spec.rs collect, then sort and dedup once at the end. In `Index::note()` first pick out the paths that are new; none is the usual case and must cost no more than today's searches. Insert a few one by one, merge two sorted lists when there are many. A merge on every insert would make ordinary writes slow. `paths` must stay sorted, as it is searched. `plan.rs:542` belongs to queries and needs no change.
- a02-4 (format on disk), last of the clean-ups: use `write_doc`, `sealed` and `put_list` of wave 0. First a test with a catalog file written by the old code: it reads, and the bytes written are the same. `store()` keeps validate, `log.sync()`, the link of the old file and `write_whole` in that order. Error texts differ per caller and stay. repair and export leave out nextLocal and ts on purpose.
- a03-12: only within log.rs. Don't import bson's K.
- a02-9: `pick()` again after reading the document; keep the lock.
- a02-6: `store::uuid` stays for upkeep.rs. a16-4: in geokeys.rs use `show::general(x, 6)`.
- a04-6 and a05-9: `Data::index`, `Path::numbered` come from wave 0; only the call in index.rs is yours.

Findings:

- **a02-1** Q5 high: A rename during cleaning makes the cleaner discard deletion markers, so deleted documents can return after a restart (store.rs)
- **a02-3** Q5 high: insert_together can leave documents out of the _id index while it is being built (store.rs)
- **a02-2** Q5 medium: Renaming or re-capping a collection during an index build leaves a half-built index nobody fills; queries and createIndexes then wait for ever (store.rs)
- **a03-1** Q5 medium: --repairTo can panic on a damaged record head with the trailer flag and length below 4 (log/salvage.rs)
- **a05-1** Q5 medium: Wildcard index key making is quadratic in the number of array paths of one document (index.rs, spec.rs)
- **a02-10** Q1 low: Doc comment of lock_dir sits on the Sizes struct (store.rs)
- **a02-11** Q3 low: The rule for Coll::choosy is written out three times (replay.rs, store.rs)
- **a02-12** Q5 low: repairTo's 'not inside the damaged directory' check can be passed with '..' or a symlink (store/repair.rs)
- **a02-4** Q3 low: The catalog file format (8-byte hash seeded 7, then a document with colls/users/roles lists) is written and checked in several places (store.rs, store/repair.rs)
- **a02-5** Q4 low: Random version-4 UUIDs are built by hand in seven places (store.rs, store/repair.rs)
- **a02-6** Q4 low: UUID BinData encoding ([16,0,0,0,4]) and decoding (v.get(5..21)) are repeated although store::uuid() exists (store.rs)
- **a02-7** Q2 low: store.rs (2886 lines) holds five or six separate jobs with clear seams (store.rs)
- **a02-8** Q1 low: rename() makes the same 'view already exists' check twice in a row (store.rs)
- **a02-9** Q1 low: Needless unsafe raw-pointer cast in Coll::fill (store.rs)
- **a03-12** Q3 low: Hash multiplier K is defined twice and a third time as a literal (log.rs)
- **a03-14** Q4 low: getrusage is wrapped in three places (log.rs)
- **a03-15** Q2 low: log.rs does several jobs; page-cache/read-ahead and opening/recovery have clear seams (log.rs)
- **a03-2** Q5 low: Oplog entry count of a slot survives a startup cut and is added to the segment that reuses the slot (log.rs)
- **a03-3** Q5 low: push_from() can underflow when another thread pushes between its two loads (log.rs)
- **a03-4** Q5 low: ask() measures segments from the newest log's mapping, also for other logs (log.rs)
- **a03-5** Q5 low: Startup deletes any <number>.seg file whose number is 8192 or more (log.rs)
- **a03-6** Q1 low: Overlay.bytes is never used and Overlay.count is written but never read (mvcc.rs)
- **a03-9** Q3 low: The 120 bytes per remembered version is written twice (mvcc.rs)
- **a04-6** Q3 low: Lookup of an index by name, including _id_, is written out about ten times (store.rs)
- **a05-2** Q3 low: Per-document index key limit and its error are written out four times (geokeys.rs, index.rs, spec.rs)
- **a05-4** Q1 low: Doc comment of Def::shape sits on Def::keyed (index.rs)
- **a05-9** Q4 low: 'Has this path a numeric part' is written out in many places, one of them differently (index.rs)
- **a06-8** = a02-5 and a02-6 Q4 low: UUID v4 making and UUID BinData framing are hand-written in many places (store.rs, store/repair.rs)
- **a07-10** = a02-5 (and a13-11 for name_of) Q4 low: Version-4 UUID generation is written out in many places (store.rs, store/repair.rs)
- **a12-11** Q4 low: 'Is this an internal database?' is spelled out about eighteen times (store.rs)
- **a12-12** = a03-14 Q4 low: getrusage is wrapped in unsafe three times (log.rs)
- **a13-10** Q4 low: No constructor for an Err value: 'extra: vec![]' is written out over 40 times (log.rs, store/repair.rs)
- **a13-11** Q4 low: Two identical public hex() functions, plus inline copies (store.rs)
- **a15-7** = a12-11 Q3 low: The list of internal databases admin/local/config is repeated in many files (store.rs)
- **a16-4** Q4 low: Two implementations of C's %g number format that disagree (geokeys.rs)
- **a16-8** Q1 low: geokeys::parse takes a key pattern it never uses (geokeys.rs, spec.rs)

## queries

Owns: acc.rs acc_parse.rs agg.rs bucket_auto.rs date.rs densify.rs distinct.rs each.rs exec.rs explain.rs expr.rs fusion.rs geonear.rs graph.rs groups.rs heap.rs held.rs join.rs logic.rs many.rs mapreduce.rs merge.rs meta.rs optimize.rs out.rs percentile.rs plan.rs project.rs query.rs round.rs runs.rs search.rs slide.rs slots.rs sorting.rs stage.rs sum.rs update.rs whole.rs window.rs window_parse.rs

Cautions:

- a14-1 with a14-2, one fix: `find_any` in `walk()`; in `hashed()` read through `mvcc::Seen { d, log, ts, over }` when `run.view` is set, with the transaction's overlay fetched BEFORE `c.look()` (as exec.rs does near 2075). Without a view it stays `d.doc`. Remember `join::State` beside the table, compare once at the start of a batch and not per input document. `copy()` leaves the table out. Test: transaction insert, update, delete; collection made in the transaction, with and without an index; snapshot session; getMore.
- a04-1: the re-test under the lock STAYS for ordinary filters, as others may have changed the document. Only the random parts count as true. All three paths: `change_many`, `change_first`, `remove_many`; $where with Math.random too. A filter such as {$sampleRate: .5, a: 1} must still re-test `a`. Under $nor or $not a part taken as true would turn the answer round: there treat the whole negated part as passed.
- a04-2: count `_id_` in `used()` for `Access::Index`, through `Data::index`; for `Access::Ids` only where `used()` is called anyway and `by_id` exists. No new work on the fast path by _id.
- a04-6: seven call sites with different extra conditions; each keeps its own (`done()`, `born`, `from`).
- a17-1: the safe minimum only (Pull and PullAll give None). a17-2: only what the second opinion says is real.
- a15-10: keep the order of first appearance; `Part::order` gives Equal for different parts.
- a15-1: as src/explain/normal.rs, a child, with `pub use`. admin.rs and main.rs need no edit. a15-5: `stage::constant` keeps its signature, js_use.rs will call it.
- a14-3: delete `want_doc`. Keep `takes_away` (in use) and `stage::listed` (cmd.rs will call it).
- a05-5, a04-12: pure moves with re-exports, after all else. `query::*` and `exec::*` are called from every lane.

Findings:

- **a14-1** Q5 high: $graphLookup ignores the transaction/snapshot view when connectToField has no index (graph.rs, join.rs)
- **a04-1** Q5 medium: Multi update/delete tests a random filter twice ($sampleRate, $rand) (exec.rs, query.rs)
- **a02-5** Q4 low: Random version-4 UUIDs are built by hand in seven places (out.rs)
- **a03-8** Q4 low: Two only_id() helpers build {_id: ..} (exec.rs)
- **a04-11** Q4 low: Three range-merge loops, and a comment that does not match plan::merge (plan.rs)
- **a04-12** Q2 low: exec.rs holds four separable jobs in 2673 lines (exec.rs)
- **a04-2** Q5 low: $indexStats never counts any use of the _id_ index (exec.rs)
- **a04-3** Q1 low: Doc comment of preds() is attached to static NOTHING (plan.rs)
- **a04-4** Q1 low: Orphaned doc line on Run::changes (exec.rs)
- **a04-5** Q4 low: Wall-clock milliseconds are read in several ways (update.rs)
- **a04-6** Q3 low: Lookup of an index by name, including _id_, is written out about ten times (exec.rs, explain.rs)
- **a04-7** Q4 low: Plan literals that repeat Plan::new (distinct.rs, exec.rs)
- **a05-10** Q4 low: 'Path is this one or below it' implemented several times (optimize.rs, project.rs)
- **a05-3** Q1 low: query::no_where is dead code (query.rs)
- **a05-5** Q2 low: query.rs (1500 lines) holds parsing, matching, plan rewrites and $expr index hints (query.rs)
- **a05-9** Q4 low: 'Has this path a numeric part' is written out in many places, one of them differently (exec.rs, meta.rs, optimize.rs, plan.rs, query.rs)
- **a06-8** = a02-5 and a02-6 Q4 low: UUID v4 making and UUID BinData framing are hand-written in many places (out.rs)
- **a07-10** = a02-5 (and a13-11 for name_of) Q4 low: Version-4 UUID generation is written out in many places (out.rs)
- **a12-11** Q4 low: 'Is this an internal database?' is spelled out about eighteen times (exec.rs, mapreduce.rs, out.rs)
- **a13-10** Q4 low: No constructor for an Err value: 'extra: vec![]' is written out over 40 times (acc_parse.rs)
- **a13-11** Q4 low: Two identical public hex() functions, plus inline copies (out.rs)
- **a14-2** Q5 low: $graphLookup hash table outlives batches, so documents inserted into `from` between getMores are missed without an index (graph.rs, join.rs)
- **a14-3** Q1 low: Dead code: Step::takes_away, agg::want_doc, stage::listed (agg.rs, stage.rs)
- **a14-4** Q1 low: Unreachable view check in $out with timeseries (out.rs)
- **a14-5** Q4 low: $lookup collects the localField values twice, identically (agg.rs)
- **a14-6** Q4 low: $merge hand-rolls 'value at a path that arrays end' although agg::under does it (merge.rs)
- **a15-1** Q2 low: explain.rs does three jobs; the filter normal form is a separate module (explain.rs)
- **a15-10** Q5 low: Gathering $or equalities is quadratic and cannot be interrupted (explain.rs)
- **a15-2** Q1 low: Stale doc comment above `hashes` belongs to `plan_of` (explain.rs)
- **a15-3** Q4 low: Same projection document and same 'whole fields' test written twice in explain_in (explain.rs)
- **a15-5** Q4 low: $geoNear re-implements the 'expression needs no document' test (geonear.rs, stage.rs)
- **a15-6** Q4 low: The 'filter matches everything' test is spelled out twice (geonear.rs, query.rs)
- **a15-7** = a12-11 Q3 low: The list of internal databases admin/local/config is repeated in many files (exec.rs, mapreduce.rs, out.rs)
- **a15-8** Q3 low: window_parse keeps its own table of time unit names and lengths (date.rs, window_parse.rs)
- **a17-1** Q5 low: Update panics when $unset a.0 and $pull a.00 hit the same array item (update.rs)
- **a17-2** Q5 low: Change stream $match with $expr on bare $$ROOT or $$CURRENT drops events (expr.rs)
- **a17-3** Q3 low: update.rs has its own copy of MAX_DOC (update.rs)
- **a17-4** Q4 low: $minN/$maxN expression repeats acc::many's check of n (many.rs)
- **a17-5** Q4 low: $minN/$maxN arguments are read by a second parser with the same codes and texts (many.rs)
- **a17-6** Q4 low: $median/$percentile answer is built twice (acc.rs, many.rs)
- **a17-7** Q1 low: expr::truthy is a needless wrapper of El::truthy (expr.rs, geonear.rs, query.rs)
- **a17-8** Q1 low: Op::copy is a hand-written Clone (update.rs)
- **a17-9** Q3 low: The FieldPath hint and name errors are written out in several places (expr.rs, project.rs)

## scripts

Owns: js.rs js_array.rs js_comp.rs js_expr.rs js_lex.rs js_lib.rs js_num.rs js_ops.rs js_parse.rs js_prim.rs js_run.rs js_text.rs js_tree.rs js_types.rs js_use.rs js_vm.rs

Cautions:

- a21-6: push the value onto `vm.temp` after the round's mark and before the call, and truncate on the error path too, as an exception leaves through `?`.
- a21-4: positions of running walks must stay valid. Compact only when nobody walks, or don't pop at all; the bytes stay counted.
- a20-4: cut on a character boundary, in the Func and in the Str arm.
- a20-1: box parameters only in arrows whose head holds a closure.
- a20-8: the entry in NAMES stays; names are positions in it.
- a20-6: the look-ahead of async must not pass a line break.
- a20-7: `stage::constant`, not `acc_parse::constant`; its Ok(None) becomes error 4544701.
- a21-8: pin hex_md5 of 0, 55, 56 and 64 bytes first.

Findings:

- **a20-4** Q5 high: Compiling nested immediately-invoked functions copies their source per level: memory grows as depth x size (js_comp.rs)
- **a20-1** Q5 medium: A closure in an arrow function's default value makes the parameter it captures read as undefined/null (js_parse.rs)
- **a20-2** Q5 medium: A RegExp whose source holds a NUL is written as a corrupt BSON regex (js.rs)
- **a20-3** Q5 medium: Code(code, scope) with a non-object scope returns a corrupt CodeWithScope element (js.rs)
- **a21-4** Q5 medium: Map/Set walk skips entries added after trailing entries are deleted (js_lib.rs)
- **a21-6** Q5 medium: Values held only in Rust locals can be collected while a callback runs (js_array.rs, js_text.rs)
- **a04-5** Q4 low: Wall-clock milliseconds are read in several ways (js_types.rs)
- **a05-8** = a13-11 Q4 low: Two identical hex() functions (js_types.rs)
- **a06-8** = a02-5 and a02-6 Q4 low: UUID v4 making and UUID BinData framing are hand-written in many places (js_types.rs)
- **a07-10** = a02-5 (and a13-11 for name_of) Q4 low: Version-4 UUID generation is written out in many places (js_types.rs)
- **a13-10** Q4 low: No constructor for an Err value: 'extra: vec![]' is written out over 40 times (js.rs, js_use.rs, js_vm.rs)
- **a13-11** Q4 low: Two identical public hex() functions, plus inline copies (js_types.rs)
- **a20-5** Q5 low: eval fails with SyntaxError when the last expression is followed by ';' and a comment (js.rs)
- **a20-6** Q5 low: Parser look-aheads skip blanks but not comments (js_parse.rs)
- **a20-7** Q4 low: $accumulator has its own constant-expression test that searches the Debug text for "Path(" (js_use.rs)
- **a20-8** Q1 low: Dead code and a misplaced comment in the parser and compiler (js_comp.rs, js_parse.rs)
- **a20-9** Q4 low: Repeated emit sequences in the compiler (TDZ hole, push a name, build a spread array) (js_comp.rs, js_expr.rs)
- **a21-1** Q5 low: Array.fill and copyWithin panic when an argument's valueOf shrinks the array (js_array.rs)
- **a21-13** Q1 low: reverse() copies the whole array just to count it (js_array.rs)
- **a21-2** Q5 low: Array.prototype.slice on an array-like panics if its length shrinks between reads (js_array.rs)
- **a21-3** Q5 low: Type toJSON methods panic when called on an empty string (js_types.rs)
- **a21-5** Q5 low: Accessor defined on an array index stores the internal getter/setter pair as the item (js_run.rs)
- **a21-7** Q5 low: JSON.parse and URI decoding accept invalid escapes (js_text.rs)
- **a21-8** = a13-11 Q4 low: js_types carries its own MD5 and hex, duplicating hash.rs (js_types.rs)
- **a21-9** Q4 low: Same helper written twice in the text library (js_prim.rs, js_text.rs)

## values

Owns: arith.rs arrays.rs bson.rs calculus.rs collation.rs compress.rs convert.rs convert_bin.rs convert_ops.rs date_format.rs date_grammar.rs date_ops.rs date_slots.rs date_text.rs dec.rs dec_math.rs digest.rs ejson.rs err.rs geo.rs hash.rs hyperbolic.rs json_text.rs num.rs objects.rs ops.rs pattern.rs quad.rs quad_fn.rs regex.rs schema.rs sets.rs show.rs stem.rs stem/compile.rs stem/english.rs string.rs text.rs text/tests.rs text/unicode.rs unicode.rs vector.rs zone.rs

Cautions:

- bson.rs, err.rs and hash.rs are used by every lane: after wave 0 change nothing there that others can see.
- a18-1 first, then a18-2 with a19-1, a18-4 last. Canonical decimals must print and compare as before; keys of indexes must not change (test: encode a list of decimals before and after).
- a18-5 and a18-6: hot code. `#[inline]`, keep the debug_assert, and compare old and new on random input in a test before the old one goes.
- a22-9: `details(validator, d) -> Vec<u8>` keeps its signature. At most 12 MB for one document, in MongoDB's two steps (see the second opinion). Build it so that the large one is never fully built. Small errors stay byte for byte the same, up to 10 consideredValues.
- a22-1: clamp in `Regex::run`; callers stay. a22-2: saturating at 2427 too.
- a16-1: shrink only the table of words, not `terms`, whose numbers are in use.
- a22-3: a zstd frame with a checksum as a test before the copy goes.
- a02-5: convert_ops.rs uses `as_v4` on its own pool of bytes, not `new_uuid`.
- a16-4: `geo::short` is private and may go; use `show::general(x, 6)`.

Findings:

- **a16-1** Q5 medium: Alternating languages inside one document make text indexing quadratic (text.rs)
- **a22-1** Q5 medium: \K reached by a subroutine call from a lookahead gives a match with start > end, and $regexFind/$regexFindAll panic (regex.rs)
- **a04-5** Q4 low: Wall-clock milliseconds are read in several ways (convert_ops.rs)
- **a06-8** = a02-5 and a02-6 Q4 low: UUID v4 making and UUID BinData framing are hand-written in many places (convert_ops.rs)
- **a09-12** Q4 low: The general 'build one BSON document' helper lives in oplog.rs and is re-implemented elsewhere (schema.rs)
- **a13-10** Q4 low: No constructor for an Err value: 'extra: vec![]' is written out over 40 times (arrays.rs, err.rs, ops.rs, sets.rs)
- **a13-11** Q4 low: Two identical public hex() functions, plus inline copies (hash.rs, show.rs)
- **a13-12** Q4 low: Two base64 codecs (convert_bin.rs)
- **a16-2** Q4 low: BinData vector header is parsed twice, with the same error codes and messages (convert_bin.rs, vector.rs)
- **a16-4** Q4 low: Two implementations of C's %g number format that disagree (geo.rs)
- **a16-5** Q4 low: Grid::cover repeats the range coalescing of join() (geo.rs)
- **a16-6** Q1 low: Unreachable second check for '$' and '.' field names in Walk::doc (text.rs)
- **a16-7** Q1 low: Spec::is_text has no callers (text.rs)
- **a16-9** Q3 low: The list of GeoJSON type names is written twice (geo.rs)
- **a18-1** Q5 low: Dec::read keeps the exponent bias on the second (non-canonical) decimal128 form (dec.rs)
- **a18-2** Q4 low: Decimal128 bytes are decoded by hand in three places that disagree (schema.rs, show.rs)
- **a18-4** Q3 low: Decimal128 limits (34 digits, bias 6176, EMIN, EMAX) are restated as literals (arith.rs, convert.rs, dec.rs, dec_math.rs, schema.rs, show.rs)
- **a18-5** Q4 low: Multiword add, subtract, times and divide-by-word are written two or three times (dec.rs, dec_math.rs, quad.rs)
- **a18-6** Q4 low: convert::decimal is a second double-to-15-digit-decimal conversion next to Dec::from_f64 (convert.rs, dec.rs)
- **a18-7** = a04-5 Q4 low: $currentDate computes epoch milliseconds itself instead of exec::now_ms() (convert_ops.rs)
- **a19-1** = a18-2 Q5 low: dec_string decodes Decimal128 itself and prints non-canonical coefficients that Dec::read counts as zero (show.rs)
- **a19-2** Q5 low: Huge negative month offset in a date string wraps inside days() and gives a garbage date (date_text.rs)
- **a19-3** Q5 low: %Z minutes offset can overflow i64 in the multiplication by 60 (date_text.rs)
- **a19-4** Q4 low: string::int is the same function as the public arrays::small (string.rs)
- **a19-5** Q4 low: date_ops::text repeats ops::end_text to finish a BSON string (date_ops.rs)
- **a19-6** Q4 low: show.rs formats UUIDs and hex by hand although convert_bin has put_uuid and put_hex (show.rs)
- **a22-11** Q2 low: regex.rs (2700 lines) holds a parser, a compiler and a matching machine in one file (regex.rs)
- **a22-2** Q5 low: Pattern size estimate overflows: deeply repeated groups pass the 64 kB check in release and panic with overflow checks (regex.rs)
- **a22-3** Q4 low: compress.rs has its own copy of xxh64 although hash.rs exports the same function (compress.rs, hash.rs)
- **a22-4** = a09-12 Q4 low: schema::doc is a line-for-line copy of oplog::doc (schema.rs)
- **a22-5** Q4 low: The 'codeName or Location<code>' rule is written twice (err.rs, schema.rs)
- **a22-7** Q4 low: The 'run of plain case-free characters' extraction is written twice (regex.rs)
- **a22-8** Q5 low: Schema::weight ignores the subschemas of patternProperties/additionalProperties, dependencies and additionalItems (schema.rs)
- **a22-9** Q5 low: Validation error details have no size limit (schema.rs)

Nothing to do here for:

- a02-5: done in wave 0
- a02-6: done in wave 0
- a07-10: done in wave 0, except convert_ops.rs: see a06-8
- a09-11: done in wave 0
- a09-17: done in wave 0
- a13-9: done in wave 0
- a03-12: bson.rs's K stays private: two formats must not hang on one constant (CONNECT.md 20)

## cluster

Owns: across.rs afar.rs balance.rs cluster.rs flow.rs mesh.rs moving.rs prepare.rs route.rs router.rs shard.rs

Cautions:

- a07-1: compare `t.key.bound(min) < t.key.bound(max)`, not documents or bytes. The check in `divide()` serves balance.rs too: an error there must end that one move, not the balancer.
- a07-2: after `op.fetch()` writes are held, but reads are not. List again THERE, before `op.still()`, as that holds back reads on the old shard too. Compare names, uuids and options, views included. If they differ, fetch the new ones in another round (at most a few), else abort; an abort must leave no views or copies on the new shard. The hold on writes runs out: renew it with `stop_writes()` between rounds, and look once more after the last one.
- a07-3: one helper for the check that `shard_collection` has at 1104, with prepareUnique included. Call it before reshard makes its index and before `begin()`.
- a07-4: count with `usable()`. removeShard of a shard that is draining already must go on telling its progress.
- a07-7: the padded zones are written in the SAME commit as the collection and its chunks. Refuse zones whose fields are no prefix.
- a08-1: the checks run inside the retry with the fresh route. Pass on errors of listIndexes except NS_NOT_FOUND.
- a08-2: only listIndexes; other commands go through `at_seat` as before. The namespace stays <db>.<coll>.
- a05-12: in `tend()` read the rows again under the session's lock and leave out busy and Prepared sessions. Deleting a row of a live promise loses a transaction across shards.
- a05-7, a02-6: keys and rows are stored; the bytes must be the same.
- a07-12: `mesh::batch` comes from wave 0; `listing`, `listed_uuid` and `stmt_error` are yours to add. Keep each caller's time limit. a07-11: share the name, not the collation condition.
- a10-9: import from `crate::hash`; `txn::hex` is not yours.
- a07-9, a08-10: last, each in commits of its own.

Findings:

- **a07-1** Q5 high: moveRange with min above max commits an overlapping chunk table and the collection stays unroutable (cluster.rs)
- **a07-2** Q5 high: A collection created while movePrimary copies is left behind on the old shard and vanishes (cluster.rs)
- **a07-3** Q5 high: reshardCollection and refineCollectionShardKey ignore existing unique indexes, so uniqueness is silently lost across shards (cluster.rs)
- **a07-4** Q5 medium: removeShard lets every shard drain; reshardCollection then panics (cluster.rs)
- **a07-6** Q5 medium: reshardCollection with unique: true records a unique shard key that no index enforces (cluster.rs)
- **a07-7** Q5 medium: shardCollection does not check or pad zone ranges defined before it (cluster.rs)
- **a08-1** Q5 medium: Shard-key index checks use a route read outside the retry, so a stale router skips them (router.rs)
- **a08-2** Q5 medium: listIndexes through a router fails when the client asks for a batch smaller than the list (router.rs)
- **a02-5** Q4 low: Random version-4 UUIDs are built by hand in seven places (cluster.rs)
- **a02-6** Q4 low: UUID BinData encoding ([16,0,0,0,4]) and decoding (v.get(5..21)) are repeated although store::uuid() exists (cluster.rs, router.rs)
- **a05-12** Q5 low: Pieces of an aborted multi-piece promise can stay in config.promisedTransactions for good (prepare.rs)
- **a05-7** Q4 low: SessionPart (session key + txnNumber) is assembled by hand in five places (prepare.rs)
- **a05-8** = a13-11 Q4 low: Two identical hex() functions (across.rs, afar.rs, cluster.rs, prepare.rs, shard.rs)
- **a06-8** = a02-5 and a02-6 Q4 low: UUID v4 making and UUID BinData framing are hand-written in many places (cluster.rs, router.rs)
- **a07-10** = a02-5 (and a13-11 for name_of) Q4 low: Version-4 UUID generation is written out in many places (cluster.rs)
- **a07-11** Q4 low: Shard-key index name and createIndexes body are built twice (cluster.rs)
- **a07-12** Q4 low: Reading another server's listCollections/listIndexes/find answers is repeated (balance.rs, cluster.rs, mesh.rs, moving.rs)
- **a07-13** Q4 low: config.shards is turned into (id, host) pairs in two identical closures (cluster.rs)
- **a07-14** Q1 low: Key::cut and Home.name are never used (route.rs)
- **a07-15** Q1 low: Garbled doc comments on give and decision; no-op statement in zone_range; stale comment in balance::run (balance.rs, cluster.rs)
- **a07-8** Q5 low: hashed_parts overflows for one part (cluster.rs)
- **a07-9** Q2 low: cluster.rs does six jobs in 2245 lines (cluster.rs)
- **a08-10** Q2 low: router.rs holds four separate jobs in 2800 lines (router.rs)
- **a08-3** Q5 low: find over several shards adds limit and skip without overflow protection (router.rs)
- **a08-4** Q1 low: Dead locals, unused parameters and a stale comment in the router (across.rs, router.rs)
- **a08-5** Q4 low: A write reply's writeErrors element is turned into Err in three identical copies (afar.rs, router.rs, shard.rs)
- **a08-6** Q4 low: Router frames reply documents by hand although bson has begin()/end() (router.rs)
- **a08-7** Q4 low: Forwarding the remaining maxTimeMS is written four times (across.rs, router.rs)
- **a08-8** = a07-12 Q4 low: Reading a cursor reply's batch is spelled out in some twenty places (afar.rs, balance.rs, cluster.rs, flow.rs, mesh.rs, moving.rs, router.rs)
- **a09-11** = a02-6 Q4 low: Writing a subtype-0 binary field is hand-rolled in many places (prepare.rs)
- **a10-9** = a13-11 Q4 low: txn::hex duplicates hash::hex (across.rs, afar.rs, cluster.rs, prepare.rs, shard.rs)
- **a11-6** Q4 low: Session is built field by field in four places (afar.rs)
- **a12-11** Q4 low: 'Is this an internal database?' is spelled out about eighteen times (cluster.rs)
- **a13-10** Q4 low: No constructor for an Err value: 'extra: vec![]' is written out over 40 times (cluster.rs, mesh.rs, moving.rs, router.rs)
- **a13-11** Q4 low: Two identical public hex() functions, plus inline copies (across.rs, afar.rs, cluster.rs, prepare.rs, shard.rs)
- **a15-7** = a12-11 Q3 low: The list of internal databases admin/local/config is repeated in many files (cluster.rs)

Nothing to do here for:

- a12-6: state.rs re-exports one, keep and rows

## replication

Owns: apply.rs config.rs follow.rs gate.rs member.rs news.rs oplog.rs peer.rs pull.rs repl.rs state.rs txn.rs

Cautions:

- a10-1: a State method that aborts an open transaction and clears `began`; use it at every abort in `take()` (`makes()` fails; a new transaction or a retryable write takes the place of the old). `end()`: replace `kind` only when it is Open; for a session that is not busy and has `began` without Open, just clear `began`. NEVER replace Prepared, Committed or Writes. In pull.rs:406 leave the loop when `quit` is set or `moves` has changed and RETURN from `stream()`: going on to apply with transactions open would run into their claims.
- a10-2: the same rule in `Held::drop`, twice. `doomed` is taken in any case. `settled` and `notify_all` stay last.
- a12-1: in `state::load` read the document first; an error must leave the old state. Then set the reason before `set_use(BLOCK, true)`, and for no block only `set_use(BLOCK, false)`. `load` runs in the thread that applies the log: take no new locks there. Leave the cluster parameters.
- a09-2: `Config::check()` also runs when the replset file is read at the start (through parse). A file that starts today must still start; keep the order of the errors in parse.
- a09-9: disk first, then memory, inside `update()`; when the write fails nothing changes. Leave `adopt()` and `reign()` by hand; member.rs:374 gives up its vote when the write fails, and that must stay. The size of the oplog changes order: a named behaviour change.
- a10-5: `work::check()` before the catalog block, nothing else in `commit()` moves. The order collections, claims, log group, catalog is what recovery relies on.
- a02-4 in repl.rs: `write_doc` and `sealed` of wave 0. Test: a replset file of the old code reads, and the bytes are equal.
- a05-7: `session_part` is a stored key; same bytes. The 72-byte record at txn.rs:189 is something else.
- a10-12: `end()` keeps its `try_lock` filter.
- a10-4: null only when the option asks for it.
- a10-9, a10-13: `txn::hex` and `txn::again` stay for cmd.rs and the cluster files.
- Splits as children with re-exports: src/repl/, src/follow/, src/state/, src/txn/commit.rs (a10-7). `repl::*` is named in admin.rs's table, `state::{one, keep, rows}` in the cluster files.

Findings:

- **a10-1** Q5 high: A transaction aborted by take() keeps `began`, so it counts as open for ever and can hang replication (pull.rs, txn.rs)
- **a12-1** Q5 high: A secondary never lifts the user write block that the primary has lifted (state.rs)
- **a09-2** Q5 medium: replSetReconfig on a config server accepts a config without configsvr:true, after which the server cannot start (config.rs, repl.rs)
- **a10-2** Q5 medium: A doomed session's kind is replaced with Aborted even when it is not an open transaction (txn.rs)
- **a02-4** Q3 low: The catalog file format (8-byte hash seeded 7, then a document with colls/users/roles lists) is written and checked in several places (repl.rs)
- **a02-6** Q4 low: UUID BinData encoding ([16,0,0,0,4]) and decoding (v.get(5..21)) are repeated although store::uuid() exists (follow.rs, oplog.rs, txn.rs)
- **a05-7** Q4 low: SessionPart (session key + txnNumber) is assembled by hand in five places (follow.rs, oplog.rs, txn.rs)
- **a05-8** = a13-11 Q4 low: Two identical hex() functions (config.rs, txn.rs)
- **a06-8** = a02-5 and a02-6 Q4 low: UUID v4 making and UUID BinData framing are hand-written in many places (follow.rs, oplog.rs, txn.rs)
- **a09-1** Q5 low: replSetSyncFrom panics and poisons the replica-set lock on a member that has not found itself (repl.rs)
- **a09-10** Q4 low: The same `fn repl(cx)` helper is defined three times (member.rs, pull.rs, repl.rs)
- **a09-11** = a02-6 Q4 low: Writing a subtype-0 binary field is hand-rolled in many places (pull.rs, txn.rs)
- **a09-15** Q4 low: A whole Config is cloned just to ask whether it is newer than a (version, term) pair (config.rs, member.rs)
- **a09-16** Q4 low: The state a member shows and the 'has data' states are each spelled out twice (member.rs, repl.rs)
- **a09-17** Q3 low: Error codes are named in one file and literal in another (member.rs, pull.rs, repl.rs)
- **a09-3** Q5 low: replSetResizeOplog takes NaN or absurd sizes, which become an oplog size of 0 (repl.rs)
- **a09-4** Q1 low: about_data is dead code (repl.rs)
- **a09-5** Q1 low: stepdown has a dead store and a no-op min/max (repl.rs)
- **a09-6** Q1 low: replSetGetStatus writes the same three fields in both branches of `if own` (repl.rs)
- **a09-7** Q1 low: stepup clones the Arc<Repl> it already holds (repl.rs)
- **a09-8** Q2 low: repl.rs mixes member state/election driving with the whole set of replSet commands (repl.rs)
- **a09-9** Q4 low: 'Change a copy of Kept, write it, then install it' is written out about ten times (member.rs, pull.rs, repl.rs)
- **a10-10** = a02-6 Q4 low: The lsid {id, uid} document is built by hand in several places (follow.rs, oplog.rs, txn.rs)
- **a10-12** Q4 low: Copying out a partition's sessions is written out five times (txn.rs)
- **a10-13** Q1 low: txn::again is a bare alias of txn::retriable, next to an unrelated router::again (member.rs, txn.rs)
- **a10-3** Q5 low: applyOps panics on a difference key that starts with a multi-byte character (apply.rs)
- **a10-4** Q5 low: updateLookup finds the document by namespace even when matchCollectionUUIDForUpdateLookup is asked for (follow.rs)
- **a10-5** Q5 low: commit() leaves made collections in the catalog when work::check() fails (txn.rs)
- **a10-6** Q2 low: follow.rs (1300 lines) holds four jobs with clear seams (follow.rs)
- **a10-7** Q2 low: The commit machinery of mvcc::Changes lives in the sessions file (txn.rs)
- **a10-8** Q2 low: A second Reader is faked just to get its name cache (follow.rs, news.rs)
- **a10-9** = a13-11 Q4 low: txn::hex duplicates hash::hex (config.rs, txn.rs)
- **a12-11** Q4 low: 'Is this an internal database?' is spelled out about eighteen times (follow.rs, news.rs, state.rs)
- **a12-13** Q1 low: Doc comments left behind on the wrong items (state.rs)
- **a12-6** Q2 low: state.rs holds five separate features and the generic system-collection helpers (state.rs)
- **a13-10** Q4 low: No constructor for an Err value: 'extra: vec![]' is written out over 40 times (pull.rs, state.rs)
- **a13-11** Q4 low: Two identical public hex() functions, plus inline copies (config.rs, txn.rs)
- **a15-7** = a12-11 Q3 low: The list of internal databases admin/local/config is repeated in many files (follow.rs, news.rs, state.rs)

## tests-suites

Owns: tests/harness chaos security documentdb mongotests drivers driverspecs cases apps

Cautions:

- T2 and T4 of CONNECT.md only, as the second opinions narrow them. T1 and T3 are not done: their findings got `no`.
- t-harness3-1 and -2 before T4. For T4 dump all cases as text before and after; the only differences may be those of the bug fixes.
- t-top2-2: `tests/harness/threads.py` comes from wave 0. Don't change its functions, tests-programs uses them.
- Cases that pin an answer which another lane changes on purpose (a04-2 $indexStats, a06-1 collStats, a01-1 killCursors, a22-9 details, a13-7): don't change them; name them to the lead.
- wire.py: `Wire.sign_in` keeps closing the connection when refused; `sign_in(run, ...)` as a function does not.

Findings:

- **t-harness3-1** Q5 medium: Constants and upsertSupplied cases never send `c`: it is taken as the collection name, so 17 cases test nothing (tests/harness/cases/found_writes.py)
- **t-sets2-1** Q5 medium: two_shards picks another collection's chunk, so the second sharded collection is not split over both shards (tests/chaos/shards.py, tests/chaos/tests.py)
- **t-sets2-3** Q5 medium: suites.py passes when a FerretDB test binary or a pytest run dies (tests/documentdb/suites.py)
- **t-sets4-1** Q5 medium: hostile.py forgets a crash that does not happen again one message at a time (tests/security/hostile.py)
- **t-top2-2** Q5 medium: Errors in test worker threads do not fail the test (tests/harness/threads.py)
- **th4-1** Q5 medium: Compound wildcard index in the SERVER-83322 case is sliced off and never made (tests/harness/cases/migration.py)
- **ts1-1** Q5 medium: documents_come_back_while_a_piece_moves hides errors in its writer threads (tests/chaos/reshard.py)
- **ts1-2** Q5 medium: indexes_made_while_a_piece_moves passes if every index operation or every move fails (tests/chaos/reshard.py)
- **t-cases2-2** Q5 low: --against hides failed random cases in the exit code (tests/harness/run.py)
- **t-cases2-3** Q5 low: A server that never listens is left running (tests/harness/servers.py)
- **t-cases2-4** Q1 low: Dead code in the harness: unused tls parameter, a needless recv expression, unused imports (tests/harness/run.py, tests/harness/speed.py, tests/harness/wire.py)
- **t-harness2-1** Q5 low: 'connections are counted' cannot fail: the lambda ends in 'and True' (tests/harness/cases/cmd_server.py)
- **t-harness2-2** Q4 low: Case-building helpers are copied between case modules although _make.py exists (tests/harness/cases/_make.py, tests/harness/cases/cmd_server.py, tests/harness/cases/cmd_state.py, tests/harness/cases/coll_collation.py, tests/harness/cases/coll_kinds.py, tests/harness/cases/crud_basic.py, tests/harness/cases/index_options.py, tests/harness/cases/type_values.py)
- **t-harness2-3** Q1 low: Small dead code in the case modules (tests/harness/cases/cmd_server.py, tests/harness/cases/cmd_state.py, tests/harness/cases/coll_collation.py, tests/harness/cases/coll_kinds.py, tests/harness/cases/crud_basic.py)
- **t-harness3-2** Q5 low: $merge-with-collation case reads `find` with an unknown field `c` instead of the merged collection (tests/harness/cases/found_by_suites.py)
- **t-harness3-3** Q5 low: BSON type 'compare' probe checks nothing for undefined, dbPointer, symbol and regex (tests/harness/cases/features.py)
- **t-harness3-4** Q4 low: area()/LISTS wrapper and command builders (agg, upd, ins, mk, find) are redefined per file with different signatures (tests/harness/cases/_make.py, tests/harness/cases/found_changes.py, tests/harness/cases/found_reads.py, tests/harness/cases/found_writes.py)
- **t-harness3-6** Q1 low: Unused helpers, imports and parameters in the case files (tests/harness/cases/features.py, tests/harness/cases/found_changes.py, tests/harness/cases/found_reads.py)
- **t-harness3-7** Q4 low: features.norm duplicates lib.text and is only a sort key (tests/harness/cases/features.py)
- **t-harness5-3** Q4 low: shard_cases.even() is a copy of lib.sorted_fields() (tests/harness/cases/shard_cases.py)
- **t-harness5-4** Q1 low: oplib.CORE_DOCS is never used (tests/harness/oplib.py)
- **t-harness5-5** Q5 low: The tool round trips label a value "nan" but store infinity, so NaN is never dumped or exported (tests/harness/cases/tools_cases.py)
- **t-harness5-6** Q1 low: Cases are patched afterwards by positional slices CASES[-19:] and CASES[-5:] (tests/harness/cases/sec_roles.py, tests/harness/cases/sec_signin.py)
- **t-harness5-7** Q1 low: class folder re-implements tempfile.TemporaryDirectory (tests/harness/cases/tools_cases.py)
- **t-sets2-10** Q4 low: The failing-disk and full-disk troubles are each written twice (tests/chaos/tests.py)
- **t-sets2-11** Q1 low: Stray lines in tests.py: a read of app.big, a second import threading, an unused parameter (tests/chaos/tests.py)
- **t-sets2-12** Q1 low: Unused variables and a stale comment in the DocumentDB tools (tests/documentdb/convert.py, tests/documentdb/record.py, tests/documentdb/stand_in.py)
- **t-sets2-2** Q1 low: writes_wait_for_transactions and move are defined twice, word for word (tests/chaos/tests.py)
- **t-sets2-4** Q5 low: sql.py --remember writes known.txt even when our server crashed or a file broke (tests/documentdb/sql.py)
- **t-sets2-5** Q5 low: Pieces.change raises UnboundLocalError instead of recording an unexpected error (tests/chaos/shards.py)
- **t-sets2-6** Q5 low: readers_that_the_log_overtakes accepts any error from the capped-collection reader (tests/chaos/tests.py)
- **t-sets2-7** Q3 low: 'Is this real MongoDB' is spelled os.path.isdir(cx.binary) in many places (tests/chaos/members.py, tests/chaos/reshard.py, tests/chaos/shards.py, tests/chaos/tests.py)
- **t-sets2-8** Q4 low: Finding a chunk and moving it to the other shard is written out about twenty times (tests/chaos/reshard.py, tests/chaos/shards.py, tests/chaos/tests.py)
- **t-sets3-3** Q1 low: No-op and convoluted lines in the jstests runner and shell (tests/mongotests/run.py, tests/mongotests/shell.mjs)
- **t-sets3-4** Q1 low: _id-first reordering in the shell's BSON writer can never run (tests/mongotests/bson.mjs, tests/mongotests/shell.mjs)
- **t-sets3-6** Q3 low: MongoDB version is written again in the test shell (tests/mongotests/run.py)
- **t-sets3-7** Q1 low: Driver tests keep a stale fallback to a server without a replica set (tests/drivers/run.py)
- **t-sets3-8** Q5 low: Comparison runners succeed when nothing was compared (tests/driverspecs/run.py, tests/mongotests/run.py)
- **t-sets4-3** Q5 low: grid.py breaks on Python 3.14: a default multiprocessing pool with unguarded top-level code (tests/security/grid.py)
- **t-sets4-4** Q4 low: Three wire clients and two sign-in hacks besides harness/wire.py (tests/harness/wire.py, tests/security/grid.py, tests/security/hostile.py, tests/security/tls.py)
- **t-sets4-5** Q5 low: grid.py leaves its servers running when it stops early (tests/security/grid.py)
- **t-sets4-6** Q5 low: An assert that cannot fail in the dashboard's TLS check (tests/security/dashboard.py)
- **t-sets4-7** Q1 low: Unused names and a dead branch in the security programs (tests/security/first_user.py, tests/security/hostile.py, tests/security/tls.py)
- **tc1-6** Q1 low: geo.py asks for a --features geo-scan build that no longer does anything (tests/cases/geo.py)
- **th1-1** Q5 low: Case inputs are silently thrown away by 'a and b', 'x if False' and '[..][:1]' expressions (tests/harness/cases/agg_expr_numeric.py, tests/harness/cases/agg_expr_string.py, tests/harness/cases/agg_stages.py, tests/harness/cases/agg_stages_joins.py)
- **th1-2** Q1 low: Unused constants and never-passed parameters in the aggregation cases (tests/harness/cases/agg_accumulators.py, tests/harness/cases/agg_expr_array.py, tests/harness/cases/agg_expr_numeric.py, tests/harness/cases/agg_stages_joins.py, tests/harness/cases/agg_windows.py)
- **th1-4** Q4 low: _make.no and oplib.bad are the same step builder under two names (tests/harness/cases/_make.py, tests/harness/oplib.py)
- **th4-10** Q1 low: resume() has an unused `skip` parameter (tests/harness/cases/repl_cases.py)
- **th4-2** Q5 low: 'connecting while databases are made and dropped' passes when a connecting client fails with a lost connection (tests/harness/cases/migration.py)
- **th4-3** Q5 low: Change-stream cases block forever if an expected event never arrives (tests/harness/cases/repl_cases.py)
- **th4-4** Q4 low: The index case files each redefine the same builders (ix, coll, find, agree, upd, ins, make, refused, NATURAL) (tests/harness/cases/_make.py, tests/harness/cases/index_kinds.py, tests/harness/cases/index_options.py, tests/harness/cases/index_special.py)
- **th4-6** Q1 low: everywhere() has an unused `setup` parameter (tests/harness/cases/query_schema_geo_text.py)
- **th4-7** Q1 low: Function cases are made with CASES[-1].update(...) followed by del CASES[-1]['steps'] (tests/harness/cases/migration.py)
- **th4-8** Q1 low: NEST's last document is written and then removed on the next line; `Ref` import unused (tests/harness/cases/index_kinds.py)
- **th4-9** Q1 low: index_special.py: a no-effect tuple-to-list rewrite of MultiPolygon, and unused imports (tests/harness/cases/index_special.py)
- **ts1-10** Q4 low: Server.raw and Server.stranger are the same function (tests/chaos/cluster.py)
- **ts1-11** Q4 low: the iptables chain is removed by two copies of the same commands (tests/chaos/cluster.py)
- **ts1-12** Q1 low: unused imports and dead code in the set (tests/apps/shadow.py, tests/chaos/load.py, tests/chaos/members.py)
- **ts1-3** Q5 low: reader threads die silently on an empty stale read (tests/chaos/members.py)
- **ts1-4** Q5 low: a hanging server counts as 'refuses to start' (tests/chaos/keyfile.py)
- **ts1-5** Q5 low: a mistyped --only runs nothing and reports success (tests/chaos/run.py)
- **ts1-6** Q5 low: a timed-out test leaves servers, mounts and iptables chains behind (tests/chaos/run.py)

## tests-programs

Owns: the rest of tests/ except tests/bugs/, and docs/

Cautions:

- A stricter check may show a real fault of the server. Don't soften the check: report it to the lead.
- Use `tests/harness/threads.py` of wave 0 (t-top2-2, t-top2-1, t-top2-3, t-top3-3). Programs must still run alone.
- crash.py, disk.py, sweep.py and upgrade.py run in CI: keep their arguments and their time.
- t-top1-4 needs a run against MongoDB; without one only drop the dead expression.
- docs/: the lines on tests/bugs/ and on the package tests in CI are yours; other lanes tell the lead what to add.

Findings:

- **t-sets3-1** Q5 medium: churn.py does not notice a server that died by itself before a restart (tests/indexes/churn.py)
- **t-top1-1** Q5 medium: fuzz.py exits 0 when the server panics or a collection is invalid (tests/fuzz.py)
- **t-top1-2** Q5 medium: geoscan.py compares $near with limit only if every distance differs (tests/geoscan.py)
- **t-top1-3** Q5 medium: $near over non-point shapes with a limit is checked vacuously (tests/geoscan.py)
- **t-top1-4** Q5 medium: compare.py never checks the order of aggregate results (tests/compare.py)
- **t-top1-6** Q5 medium: audit.py cases that want 'any error' pass when the command succeeds with a number or string (tests/audit.py)
- **t-top1-7** Q5 medium: distinct.py exits with status 0 when it finds a wrong distinct answer (tests/distinct.py)
- **t-top1-8** Q5 medium: dropped.py cannot fail: always exit 0, and prints 'fine' for a dead server (tests/dropped.py)
- **t-top1-9** Q5 medium: crash.py does not notice a server that dies by itself (tests/crash.py)
- **t-top2-1** Q5 medium: sameindex.py exits 0 when readers get unexpected errors or nothing succeeds (tests/sameindex.py)
- **t-top2-2** Q5 medium: Errors in test worker threads do not fail the test (tests/legscan.py, tests/lists.py, tests/lookup.py, tests/many.py, tests/nextpage.py, tests/parallel.py, tests/sample.py, tests/seekscan.py)
- **t-top2-3** Q5 medium: limits.py latency and disk checks pass when the measured client fails (tests/limits.py)
- **t-top2-4** Q5 medium: state.py 'its own limit' check never runs the slow pipeline (tests/state.py)
- **t-top2-5** Q5 medium: joins.py prints unexpected refusals during concurrent writes but still passes (tests/joins.py)
- **t-top3-1** Q5 medium: upgrade.py check of the new version on the old backup passes whatever the data is (tests/upgrade.py)
- **t-top3-2** Q5 medium: stress.py exits 0 even when its checks fail (tests/stress.py)
- **t-top3-3** Q5 medium: An exception in a writer thread is printed but the test still says fine (tests/streams.py, tests/textbest.py)
- **t-sets3-2** Q5 low: churn.py asks the same three random questions instead of nine different ones (tests/indexes/churn.py)
- **t-top1-11** Q4 low: disk.py 'memory' handles only cgroup v1 while 'cold' beside it handles v1 and v2 (tests/disk.py)
- **t-top1-12** Q5 low: dashboard.mjs misses servers killed by a signal and then hangs on cleanup (tests/dashboard.mjs)
- **t-top1-13** Q1 low: Small dead code in the test programs (tests/attack.py, tests/disk.py, tests/fail.c)
- **t-top1-14** Q1 low: distinct.py and dropped.py are referred to by nothing (docs/testing.md)
- **t-top1-5** Q1 low: The positional-update comparison is switched off with 'if 0' (tests/compare.py)
- **t-top2-10** Q5 low: repair.py silently drops the bad-disk-block damage when fail.so is absent (tests/repair.py)
- **t-top2-7** Q5 low: notscan.py counts a failing index-backed sorted find as 'refused' (tests/notscan.py)
- **t-top2-8** Q1 low: limits.py says a covered query must not give null for a missing field, then accepts null (docs/testing.md, tests/limits.py)
- **t-top2-9** Q5 low: limits.py with a misspelt section name runs nothing and exits 0 (tests/attack.py, tests/audit.py, tests/limits.py)
- **t-top3-4** Q1 low: Dead 'from' marker on Stream in streams.py (tests/streams.py)
- **t-top3-7** Q5 low: tls.py leaves its temp directory behind on every run (tests/state.py, tests/tls.py)
- **t-top3-8** Q1 low: tests/tls.py is referred to by nothing, beside a second TLS test in tests/security (docs/testing.md)
- **tpw1-10** Q1 low: CI never runs the Node or Python package tests (docs/testing.md)
- **ts1-12** Q1 low: unused imports and dead code in the set (tests/bench/load.c)
- **ts1-7** Q5 low: with ONLY, server runs skip the index while library runs build it (tests/bench/run.py)
- **ts1-8** Q1 low: the load workload builds every 500-document batch twice (tests/bench/load.c)

## packages

Owns: packages/ library/ tools/ .github/ docker/ src/web/ build.rs Cargo.toml README.md

Cautions:

- tpw1-1: hash all files but src/web. That makes every saved index be built once more; say so. tc1-6 in the same commit, in build.rs, the three Cargo.toml.
- After a change in src/web run tools/pack_web.py; `cargo test packed` checks it. src/web.rs belongs to commands.
- tpw1-2, tpw1-3: a list of names to take out, not of names to let in.
- tpw1-10: a debug build of the library, in a job of its own with its own time limit, so that the checks of today don't get slower.
- tpw1-9: a value with $ keys must be refused before anything is sent.

Findings:

- **t-pkg-web-ci2-2** Q5 medium: ISODate without a zone is read as local time, not UTC as in the shell (web/bson.js, web/packed/bson.js.z)
- **tpw1-1** Q5 medium: Source hash for saved indexes skips the data files that decide index keys (build.rs)
- **tpw1-2** Q5 medium: createIndex copies command options (writeConcern, w, j, comment, maxTimeMS) into the index specification (packages/node/index.js, packages/node/test/package.test.js)
- **tpw1-3** Q5 medium: createCollection sends w/j/journal and BSON options as fields of the create command (packages/node/index.js, packages/node/test/package.test.js)
- **tpw1-4** Q5 medium: readConcern given as a string fails for reads (packages/node/index.js, packages/node/test/package.test.js)
- **tpw1-5** Q5 medium: FindCursor.clone() lets the original find options override later chained settings (packages/node/index.js, packages/node/test/package.test.js)
- **t-pkg-web-ci2-1** Q5 low: Dashboard writes '2 daies' for any time of two days or more (web/app.js, web/packed/app.js.z)
- **t-pkg-web-ci2-3** Q4 low: Changing collection resets the view state in ACT.open but not in New/Delete collection (web/app.js, web/packed/app.js.z)
- **t-pkg-web-ci2-4** Q5 low: History answer can be filed under the wrong time range (web/app.js, web/packed/app.js.z)
- **t-pkg-web-ci2-6** Q5 low: readme_chart.py is a syntax error before Python 3.12 (tools/readme_chart.py)
- **tc1-6** Q1 low: geo.py asks for a --features geo-scan build that no longer does anything (Cargo.toml, build.rs, library/Cargo.toml, packages/rust/engine/Cargo.toml)
- **tpw1-10** Q1 low: CI never runs the Node or Python package tests (.github/workflows/checks.yml)
- **tpw1-7** Q5 low: insertMany with a null or undefined element stores {document: null} instead of failing (packages/node/index.js, packages/node/test/package.test.js)
- **tpw1-8** Q5 low: keys() reads ['loc','2dsphere'] (also 'text', 'hashed', '2d') as two ascending fields (packages/node/index.js, packages/node/test/package.test.js)
- **tpw1-9** Q5 low: Rust replace_one/replace_with runs an operator update when the value has $ keys (packages/rust/src/lib.rs)

## Not done

- tc1-1: the owner has to supply the runner or have the files removed
- t-cases2-1: the owner has to supply the runner or have the files removed
- tc1-2: the owner has to supply the runner or have the files removed
- tc1-3: the owner has to supply the runner or have the files removed
- tc1-4: the owner has to supply the runner or have the files removed
- tc1-5: the owner has to supply the runner or have the files removed
- tc1-7: the owner has to supply the runner or have the files removed
- tpw1-6: changes what callers get; for a release of its own
- a06-11: log lines stay as operators know them
- tpw1-11: versions of the packages stay as they are
