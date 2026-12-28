#!/usr/bin/env python3
"""Makes LANES.md: which lane owns which file, and what each has to do. Every file has exactly one owner."""
import re,json,glob,collections,subprocess,fnmatch
F={d['id']:d for d in json.load(open('audit-notes/all.json'))};V={}
for f in glob.glob('audit-notes/verdicts/*.jsonl'):
    for l in open(f): d=json.loads(l);V[d['id']]=d
L={
'commands':('cmd net web embed lock work main pool c turns baton crew unread spare waits mcp agents tls changes tools',),
'admin':('admin upkeep users rights auth check shape options params server status recent seen failpoint fail guard session info analyze bulk redact expire part own pack',),
'storage':('store store/* log log/* mvcc ids btree replay index spec geokeys rebuild saved backup restore',),
'queries':('exec plan query distinct optimize explain graph join agg stage groups held runs out merge mapreduce geonear project meta update expr many each logic acc acc_parse sum percentile whole window window_parse fusion densify bucket_auto round slide slots date sorting heap search',),
'scripts':('js js_*',),
'values':('dec dec_math convert convert_bin convert_ops show string date_* zone arith arrays sets objects ejson json_text pattern quad quad_fn calculus hyperbolic num text text/* stem stem/* geo vector regex unicode collation compress hash schema digest bson err ops',),
'cluster':('cluster balance route moving shard mesh router across afar flow prepare',),
'replication':('repl member pull config peer oplog txn follow news apply gate state',),
}
def lane(f):
    if f.startswith('src/web/') or f.startswith(('packages/','tools/','library/','.github/','docker')) or f.endswith(('.txt','LICENSE')) and not f.startswith('tests/') or f in('.dockerignore','.gitignore','Cargo.lock','Dockerfile','rustfmt.toml','Cargo.toml','README.md','DESIGN.md','build.rs'): return 'packages'
    if f.startswith('tests/bugs/'): return 'each lane its own files'
    if re.match(r'tests/(harness|chaos|security|documentdb|mongotests|drivers|driverspecs|cases|apps)/',f): return 'tests-suites'
    if f.startswith(('tests/','docs/')): return 'tests-programs'
    n=f.removeprefix('src/').rsplit('.',1)[0]
    n=n if n in 'log/* store/*' or any(n in p.split() for (p,) in L.values()) else n.split('/')[0] # a child module (src/net/pool.rs) goes with its parent
    m=[k for k,(p,) in L.items() if n in p.split()] or [k for k,(p,) in L.items() if any('*' in x and fnmatch.fnmatch(n,x) for x in p.split())]
    return m[0] if len(m)==1 else '?'+str(m)
SKIP={ # id: why it isn't done
**{i:'the owner has to supply the runner or have the files removed' for i in 'tc1-1 t-cases2-1 tc1-2 tc1-3 tc1-4 tc1-5 tc1-7'.split()},
'tpw1-6':'changes what callers get; for a release of its own','a06-11':'log lines stay as operators know them','tpw1-11':'versions of the packages stay as they are'}
# The same work under several ids: do the first, close the others with it in the lane's report.
SAME={'a06-8':'a02-5 and a02-6','a07-10':'a02-5 (and a13-11 for name_of)','a10-10':'a02-6','a09-11':'a02-6','a05-8':'a13-11','a10-9':'a13-11','a21-8':'a13-11','a15-7':'a12-11','a12-12':'a03-14','a18-7':'a04-5','a22-4':'a09-12','a08-8':'a07-12','a19-1':'a18-2'}
# Work that a lane's files seem to need, but that is done elsewhere or not at all.
W='done in wave 0'
NOTHERE={
('commands','a08-7'):'the helper is mesh::put_left, not work.rs',
('commands','a15-1'):'the new module is a child of explain.rs, main.rs stays as it is',
('commands','a06-12'):'the new module is a child of admin.rs, which re-exports its functions',
('admin','a15-1'):'explain.rs re-exports normal()',('admin','a09-8'):'repl.rs re-exports its commands',
('cluster','a12-6'):'state.rs re-exports one, keep and rows',
('values','a02-5'):W,('values','a02-6'):W,('values','a07-10'):W+', except convert_ops.rs: see a06-8',('values','a09-11'):W,('values','a09-17'):W,('values','a13-9'):W,
('values','a03-12'):"bson.rs's K stays private: two formats must not hang on one constant (CONNECT.md 20)",
}
KEEP='In every lane: these names are used by files of another lane, so they stay until the lead has merged all lanes, even when nothing in your own files calls them any more: `txn::hex` (a re-export since wave 0), `txn::again`, `store::uuid`, `check::shown`, `check::absent`, `explain::doc_of` (a re-export), `explain::{normal, hashes, plan_of, may, explain, explain_of}`, `stage::listed`, `stage::constant`, `net::settled`, `mvcc::only_id`, `ops::fault` and `oplog::doc` (both for good). In general: before you delete, rename or change the signature of anything `pub`, grep all of src/. If a file outside your lane uses it, leave it and list it under "needs from others". Your lane must compile alone on top of wave 0.'
CAUTIONS={
'commands':[
"a11-1: `sends` holds places in `self.out`. Before `land()` computes `by` (it is handed to `owe()`), and before the `c.reply(out)` calls and the `drain()` in `look_again()`, copy this connection's entries, in order, to the end of `c.out` and remove them from `sends`. An entry with `wrote` must set `c.wrote`, or an acknowledged write goes out before it is in the files. Don't call `flush()` there: it calls `drain()`, which starts commands. `land()` also runs for connections that close or sleep again: a reply that was already made must still go out before a sleep.",
"a11-2: clear `has_written()` before `handle()` and read it once after. It must hold for Done, Owes and Close, and the park for a flush (`c.wait`) stays as it is.",
"a11-3: `notify_all` only when `later` was drained, not on every `add()`.",
"a01-1: check each cursor against the CURSOR's namespace, not the command's. The owner may always kill. Don't hold the cursor table's lock while the rights are looked up if that code does not today. Name it as a behaviour change.",
"a11-6: `Session::new(who, local, met)`. local decides the localhost exception: net by address, web false, afar and embed true. met: net and embed false, web and afar true. net shares `gone` with its Conn. Check web.rs:688 and agents.rs too. Compare field by field.",
"a12-4: wave 0 has `embed::renew_rw` and `params::forked()`; your part is the one call in `child()`. Test: a thread holds the read lock while the process forks.",
"a22-9: schema.rs (lane values) bounds the details of ONE document. Yours is the sum over writeErrors in one reply: past 16 MB leave errInfo out of further entries, never the entry, its index or its code. Don't touch the details' own format.",
"a11-4: a peek that gives bytes or would block is not gone; only 0 bytes is.",
"a11-7: after a11-1, -2, -3, as src/net/pool.rs, a child of net.rs. `net::settled` and `net::STACK` stay where others find them. main.rs and work.rs need no edit.",
"a14-3: call `stage::listed`; the error text and code must stay the same. `Step::takes_away` is in use.",
"cmd.rs is the file most others call into (`cmd::generic`, `known`, `hint`, `open_cursor`, `Kind`, ...): the split re-exports all of them.",
"agents.rs, changes.rs, mcp.rs and tools.rs are newer than the audit: nothing to fix there, but they call things in other files. Grep them before you remove anything."],
'admin':[
"a13-3: keep the catalog locked over restoring users and roles AND setting `settled`; `create_user` tests it under that lock. Never let `settled` go from true to false once a user has been stored: that would open the localhost exception again.",
"a13-4: only null is let through. The rights check stays skipped for the first user alone.",
"a13-2: this changes the made-up salt for unknown names only. Stored credentials must not change.",
"a13-5: take `cx.roles()?` before the catalog lock.",
"a13-7: refuse the upsert with an error before anything is written. mongorestore's _mergeAuthzCollections must go on working.",
"a13-12: only the encoder. `unbase64` reads stored credentials and stays as lenient as it is.",
"a06-1: nindexes of a clustered collection stays 1. See the second opinion; `$indexStats` and analyze.rs stay as they are.",
"a13-1: the second opinion lists arms that are alive although the finding calls them dead. When in doubt an arm stays.",
"a16-4: use `show::general(x, 6)` at check.rs:199 and in failpoint.rs. `check::shown` itself stays for geokeys.rs until the lead removes it.",
"a13-9: use `err::missing` and `err::unknown_field`; they take the whole path. Leave the wrong-type helpers. a13-10: convert only lines you touch anyway.",
"a22-9: `schema::details` keeps its signature and bounds itself, so options.rs probably needs nothing.",
"a06-12: profiler only, as src/admin/profile.rs with a re-export; index commands stay."],
'storage':[
"a02-1 (lost deletes): test `c.drop` after EVERY `c.write()` in `clean()`, not once per segment. If set: drop the collection lock FIRST, then look in the catalog (rename holds the collection and waits for the catalog; the other order deadlocks). If the catalog has a collection with this id, return Ok(false); if not, go on as today. Return before `live` is judged and before `retire`/`release`. Copies made so far do no harm. The fix has to hold for `live == 0` and for a replica set, where a segment is retired whatever is live. Needs the tiny-segments build; test alone and with `repl`.",
"a02-2: there are TWO places that move the Data: `store.rs move_to()` and `replay.rs Applier::catalog()` (a secondary applying the rename while a query there builds `by_id`). Both have to drop an unfinished `by_id`; move_to also unfinished entries of `idx`. In replay.rs don't touch `idx`: the applier builds those itself, one after another, and one that is dropped would be missing on this member for good. Do it before `mem::take`, under the lock that is held. The builder must end with a clear error and not touch the new collection.",
"a02-3: return None from `insert_together` when `by_id` is there and not done. Nothing else in that function changes; it runs with the log's group half open.",
"a03-2: reset `entries` where the slot is taken into use or cut, and recount it for the segment that is cut in the middle. It is a number in memory; the files stay as they are.",
"a03-5: skip only numbers >= SLOTS. Everything with a valid number is treated as today, empty ones too.",
"a03-1: `shaped()` in `behind()`; `rec()` is a hot path and stays.",
"a05-1: two parts. In spec.rs collect, then sort and dedup once at the end. In `Index::note()` first pick out the paths that are new; none is the usual case and must cost no more than today's searches. Insert a few one by one, merge two sorted lists when there are many. A merge on every insert would make ordinary writes slow. `paths` must stay sorted, as it is searched. `plan.rs:542` belongs to queries and needs no change.",
"a02-4 (format on disk), last of the clean-ups: use `write_doc`, `sealed` and `put_list` of wave 0. First a test with a catalog file written by the old code: it reads, and the bytes written are the same. `store()` keeps validate, `log.sync()`, the link of the old file and `write_whole` in that order. Error texts differ per caller and stay. repair and export leave out nextLocal and ts on purpose.",
"a03-12: only within log.rs. Don't import bson's K.",
"a02-9: `pick()` again after reading the document; keep the lock.",
"a02-6: `store::uuid` stays for upkeep.rs. a16-4: in geokeys.rs use `show::general(x, 6)`.",
"a04-6 and a05-9: `Data::index`, `Path::numbered` come from wave 0; only the call in index.rs is yours."],
'queries':[
"a14-1 with a14-2, one fix: `find_any` in `walk()`; in `hashed()` read through `mvcc::Seen { d, log, ts, over }` when `run.view` is set, with the transaction's overlay fetched BEFORE `c.look()` (as exec.rs does near 2075). Without a view it stays `d.doc`. Remember `join::State` beside the table, compare once at the start of a batch and not per input document. `copy()` leaves the table out. Test: transaction insert, update, delete; collection made in the transaction, with and without an index; snapshot session; getMore.",
"a04-1: the re-test under the lock STAYS for ordinary filters, as others may have changed the document. Only the random parts count as true. All three paths: `change_many`, `change_first`, `remove_many`; $where with Math.random too. A filter such as {$sampleRate: .5, a: 1} must still re-test `a`. Under $nor or $not a part taken as true would turn the answer round: there treat the whole negated part as passed.",
"a04-2: count `_id_` in `used()` for `Access::Index`, through `Data::index`; for `Access::Ids` only where `used()` is called anyway and `by_id` exists. No new work on the fast path by _id.",
"a04-6: seven call sites with different extra conditions; each keeps its own (`done()`, `born`, `from`).",
"a17-1: the safe minimum only (Pull and PullAll give None). a17-2: only what the second opinion says is real.",
"a15-10: keep the order of first appearance; `Part::order` gives Equal for different parts.",
"a15-1: as src/explain/normal.rs, a child, with `pub use`. admin.rs and main.rs need no edit. a15-5: `stage::constant` keeps its signature, js_use.rs will call it.",
"a14-3: delete `want_doc`. Keep `takes_away` (in use) and `stage::listed` (cmd.rs will call it).",
"a05-5, a04-12: pure moves with re-exports, after all else. `query::*` and `exec::*` are called from every lane."],
'scripts':[
"a21-6: push the value onto `vm.temp` after the round's mark and before the call, and truncate on the error path too, as an exception leaves through `?`.",
"a21-4: positions of running walks must stay valid. Compact only when nobody walks, or don't pop at all; the bytes stay counted.",
"a20-4: cut on a character boundary, in the Func and in the Str arm.",
"a20-1: box parameters only in arrows whose head holds a closure.",
"a20-8: the entry in NAMES stays; names are positions in it.",
"a20-6: the look-ahead of async must not pass a line break.",
"a20-7: `stage::constant`, not `acc_parse::constant`; its Ok(None) becomes error 4544701.",
"a21-8: pin hex_md5 of 0, 55, 56 and 64 bytes first."],
'values':[
"bson.rs, err.rs and hash.rs are used by every lane: after wave 0 change nothing there that others can see.",
"a18-1 first, then a18-2 with a19-1, a18-4 last. Canonical decimals must print and compare as before; keys of indexes must not change (test: encode a list of decimals before and after).",
"a18-5 and a18-6: hot code. `#[inline]`, keep the debug_assert, and compare old and new on random input in a test before the old one goes.",
"a22-9: `details(validator, d) -> Vec<u8>` keeps its signature. At most 12 MB for one document, in MongoDB's two steps (see the second opinion). Build it so that the large one is never fully built. Small errors stay byte for byte the same, up to 10 consideredValues.",
"a22-1: clamp in `Regex::run`; callers stay. a22-2: saturating at 2427 too.",
"a16-1: shrink only the table of words, not `terms`, whose numbers are in use.",
"a22-3: a zstd frame with a checksum as a test before the copy goes.",
"a02-5: convert_ops.rs uses `as_v4` on its own pool of bytes, not `new_uuid`.",
"a16-4: `geo::short` is private and may go; use `show::general(x, 6)`."],
'cluster':[
"a07-1: compare `t.key.bound(min) < t.key.bound(max)`, not documents or bytes. The check in `divide()` serves balance.rs too: an error there must end that one move, not the balancer.",
"a07-2: after `op.fetch()` writes are held, but reads are not. List again THERE, before `op.still()`, as that holds back reads on the old shard too. Compare names, uuids and options, views included. If they differ, fetch the new ones in another round (at most a few), else abort; an abort must leave no views or copies on the new shard. The hold on writes runs out: renew it with `stop_writes()` between rounds, and look once more after the last one.",
"a07-3: one helper for the check that `shard_collection` has at 1104, with prepareUnique included. Call it before reshard makes its index and before `begin()`.",
"a07-4: count with `usable()`. removeShard of a shard that is draining already must go on telling its progress.",
"a07-7: the padded zones are written in the SAME commit as the collection and its chunks. Refuse zones whose fields are no prefix.",
"a08-1: the checks run inside the retry with the fresh route. Pass on errors of listIndexes except NS_NOT_FOUND.",
"a08-2: only listIndexes; other commands go through `at_seat` as before. The namespace stays <db>.<coll>.",
"a05-12: in `tend()` read the rows again under the session's lock and leave out busy and Prepared sessions. Deleting a row of a live promise loses a transaction across shards.",
"a05-7, a02-6: keys and rows are stored; the bytes must be the same.",
"a07-12: `mesh::batch` comes from wave 0; `listing`, `listed_uuid` and `stmt_error` are yours to add. Keep each caller's time limit. a07-11: share the name, not the collation condition.",
"a10-9: import from `crate::hash`; `txn::hex` is not yours.",
"a07-9, a08-10: last, each in commits of its own."],
'replication':[
"a10-1: a State method that aborts an open transaction and clears `began`; use it at every abort in `take()` (`makes()` fails; a new transaction or a retryable write takes the place of the old). `end()`: replace `kind` only when it is Open; for a session that is not busy and has `began` without Open, just clear `began`. NEVER replace Prepared, Committed or Writes. In pull.rs:406 leave the loop when `quit` is set or `moves` has changed and RETURN from `stream()`: going on to apply with transactions open would run into their claims.",
"a10-2: the same rule in `Held::drop`, twice. `doomed` is taken in any case. `settled` and `notify_all` stay last.",
"a12-1: in `state::load` read the document first; an error must leave the old state. Then set the reason before `set_use(BLOCK, true)`, and for no block only `set_use(BLOCK, false)`. `load` runs in the thread that applies the log: take no new locks there. Leave the cluster parameters.",
"a09-2: `Config::check()` also runs when the replset file is read at the start (through parse). A file that starts today must still start; keep the order of the errors in parse.",
"a09-9: disk first, then memory, inside `update()`; when the write fails nothing changes. Leave `adopt()` and `reign()` by hand; member.rs:374 gives up its vote when the write fails, and that must stay. The size of the oplog changes order: a named behaviour change.",
"a10-5: `work::check()` before the catalog block, nothing else in `commit()` moves. The order collections, claims, log group, catalog is what recovery relies on.",
"a02-4 in repl.rs: `write_doc` and `sealed` of wave 0. Test: a replset file of the old code reads, and the bytes are equal.",
"a05-7: `session_part` is a stored key; same bytes. The 72-byte record at txn.rs:189 is something else.",
"a10-12: `end()` keeps its `try_lock` filter.",
"a10-4: null only when the option asks for it.",
"a10-9, a10-13: `txn::hex` and `txn::again` stay for cmd.rs and the cluster files.",
"Splits as children with re-exports: src/repl/, src/follow/, src/state/, src/txn/commit.rs (a10-7). `repl::*` is named in admin.rs's table, `state::{one, keep, rows}` in the cluster files."],
'tests-suites':[
"T2 and T4 of CONNECT.md only, as the second opinions narrow them. T1 and T3 are not done: their findings got `no`.",
"t-harness3-1 and -2 before T4. For T4 dump all cases as text before and after; the only differences may be those of the bug fixes.",
"t-top2-2: `tests/harness/threads.py` comes from wave 0. Don't change its functions, tests-programs uses them.",
"Cases that pin an answer which another lane changes on purpose (a04-2 $indexStats, a06-1 collStats, a01-1 killCursors, a22-9 details, a13-7): don't change them; name them to the lead.",
"wire.py: `Wire.sign_in` keeps closing the connection when refused; `sign_in(run, ...)` as a function does not."],
'tests-programs':[
"A stricter check may show a real fault of the server. Don't soften the check: report it to the lead.",
"Use `tests/harness/threads.py` of wave 0 (t-top2-2, t-top2-1, t-top2-3, t-top3-3). Programs must still run alone.",
"crash.py, disk.py, sweep.py and upgrade.py run in CI: keep their arguments and their time.",
"t-top1-4 needs a run against MongoDB; without one only drop the dead expression.",
"docs/: the lines on tests/bugs/ and on the package tests in CI are yours; other lanes tell the lead what to add."],
'packages':[
"tpw1-1: hash all files but src/web. That makes every saved index be built once more; say so. tc1-6 in the same commit, in build.rs, the three Cargo.toml.",
"After a change in src/web run tools/pack_web.py; `cargo test packed` checks it. src/web.rs belongs to commands.",
"tpw1-2, tpw1-3: a list of names to take out, not of names to let in.",
"tpw1-10: a debug build of the library, in a job of its own with its own time limit, so that the checks of today don't get slower.",
"tpw1-9: a value with $ keys must be refused before anything is sent."],
}
if __name__=='__main__':
    files=subprocess.check_output(['git','ls-files'],text=True).split('\n')
    own={f:lane(f) for f in files if f and not f.startswith('audit-notes')}
    bad=[f for f,l in own.items() if l.startswith('?')]; assert not bad,bad
    todo=collections.defaultdict(dict); done=set()
    for i,v in V.items():
        if v['verdict']=='rejected' or v['worth']=='no' or i in SKIP: continue
        fs=sorted({x.split(':')[0] for x in v['files']})
        for f in fs: todo[lane(f)].setdefault(i,[]).append(f)
        done.add(i)
    o=['# Lanes\n','A finding that touches files of several lanes is done by each lane in its own files. The lane named first in "at" writes the test.\n']
    o.append(KEEP+'\n\nHelpers of wave 0: see WAVE0.md. A finding marked `=` is the same work as the one named.')
    for k in [*L,'tests-suites','tests-programs','packages']:
        fs=[f for f,l in own.items() if l==k and f.startswith('src/') and f.endswith('.rs')]
        o.append(f'\n## {k}\n\nOwns: '+(' '.join(f.removeprefix("src/") for f in fs) if k in L else 'tests/harness chaos security documentdb mongotests drivers driverspecs cases apps' if k=='tests-suites' else 'the rest of tests/ except tests/bugs/, and docs/' if k=='tests-programs' else 'packages/ library/ tools/ .github/ docker/ src/web/ build.rs Cargo.toml README.md')+'\n')
        o.append('Cautions:\n'); o+=[f'- {c}' for c in CAUTIONS[k]]; o.append('\nFindings:\n')
        for i,f in sorted(todo[k].items(),key=lambda t:(['high','medium','low'].index(V[t[0]]['sev']),t[0])):
            if (k,i) in NOTHERE: continue
            o.append(f"- **{i}**{' = '+SAME[i] if i in SAME else ''} {F[i]['q'][:2]} {V[i]['sev']}: {F[i]['title']} ({', '.join(x.removeprefix('src/') for x in f)})")
        no=[f'- {i}: {w}' for (l,i),w in NOTHERE.items() if l==k]
        if no: o+=['\nNothing to do here for:\n',*no]
        for i in {i for l,i in NOTHERE if l==k}: assert i in todo[k],(k,i)
    x=[k for k in todo if k not in [*L,'tests-suites','tests-programs','packages']]
    o.append('\n## Not done\n'); o+=[f'- {i}: {w}' for i,w in SKIP.items()]
    open('audit-notes/LANES.md','w').write('\n'.join(o)+'\n')
    print({k:len(v) for k,v in todo.items()},x,len(done))
