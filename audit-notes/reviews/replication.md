# Review of lane replication

No regression found that loses, doubles or rolls back a majority-acknowledged write. The splits are pure moves. One small behaviour change the report does not name (1), one path a10-4 does not reach (2), and the cause and a fix for the older insert/rename bug (3).

## Problems in the lane

1. **src/txn.rs, `Drop for Held`, the `panicking()` branch: a retryable write that panicked may run a second time.** Traced, low.
   - Before, the branch turned every kind into Aborted, so the same txnNumber was then refused with 217. Now `Kind::Writes` stays (LANES.md asked for that). `did()` runs only after the write is in the log. So for a panic between the two, sending the same txnNumber again finds no statement and applies e.g. `$inc` once more. It needs a panic at that point, and "internal error" carries no retry label.
   - The rule is right for `doomed`; only the panicking branch lost something. Smallest fix: there, after `take_open`, `if matches!(self.kind, Kind::Writes(_)) { self.kind = Kind::Aborted; }`. Or name it in the PR.

2. **src/flow.rs:116: `matchCollectionUUIDForUpdateLookup` (a10-4) is an error through a router.** Reproduced; the old program does the same.
   - `$changeStream: {fullDocument: "updateLookup", matchCollectionUUIDForUpdateLookup: true}` on a router answers "matchCollectionUUIDForUpdateLookup may only be specified when fullDocument is 'updateLookup'". The router takes `fullDocument` out of what it sends to the shards but leaves this option in.
   - Smallest fix: take both out: `!(looks && matches!(e.key, b"fullDocument" | b"matchCollectionUUIDForUpdateLookup"))`. The stream then opens, but the router's own lookup is by name, so the option has no effect there. Say so, or carry the uuid later.

## 3. The older bug: an insert logged after the rename that dropped its collection

Reproduced at once on both programs (6 inserters into `x`, one `renameCollection y -> x, dropTarget`, 15 s, one member): new 41,427 of 129,756 confirmed inserts had an oplog entry without `op` and `ns`; old 45,150 of 129,828. Nothing of the lane is involved, and it is not rare.

**Cause**, src/store.rs:
- `Db::rename` locks the data of the SOURCE only (`take(&c)`). Of the target it only reads `users`.
- `move_to` takes the target out of the catalog, `save` writes the rename's record to the log and the catalog, and only then `discard(old)` sets `old.drop`.
- A writer that already has the target's `Arc<Coll>` takes its data lock in between, sees `drop == false` (cmd/writes.rs:263) and logs its record. That record comes after the one that ended the name, so `named(id, ts)` finds nothing: no `op`, no `ns`, no event. The document is in the dropped collection, and the client was told ok.
- `drop_coll` is right because it holds the collection's lock from before the record until after `discard`. `$out` and `applyOps` go through `rename` and have the bug too. `limit()` (convertToCapped) does not: source and target are the same.
- The check of the target's `users` has the same gap: a transaction can begin to use the target after it.

**Fix**: hold the target's data lock too, until `drop` is set. NOT COMPILED OR RUN (no cargo for this review).

In `Db::rename`, from `let mut d` to the end of the loop:
```rust
            let mut d = self.take(&c)?;
            let old = self.catalog()?.colls.get(to).cloned();
            // Held until the target counts as dropped, or a write to it could get into the log behind the rename. The wait has an
            // end, as who has the target locked may want the source.
            let lock = match &old {
                Some(o) => match o.data.write(Some(Duration::from_millis(100))) {
                    None => {
                        drop(d);
                        work::look()?;
                        continue;
                    }
                    x => x,
                },
                None => None,
            };
            if old.as_ref().is_some_and(|o| o.users.load(Acquire) > 0) {
                drop(lock);
                drop(d);
                self.wait()?;
            } else if !c.drop.load(Acquire) {
                match self.move_to(&c, &mut d, to, c.options(), replace, old.as_deref()) {
                    Err(e) if e.code == crate::exec::MOVED => {} // the target is another one by now
                    r => return r,
                }
            }
```
In `move_to`, a last parameter, and the first check:
```rust
    /// `there`: what has the name `to` now, locked by the caller.
    fn move_to(&self, c: &Coll, d: &mut Data, to: &str, options: Arc<Options>, replace: bool, there: Option<&Coll>) -> Res<()> {
        let mut cat = self.change_catalog();
        if c.drop.load(Acquire) || cat.colls.get(to).map(Arc::as_ptr) != there.map(std::ptr::from_ref) {
            return err(crate::exec::MOVED, "");
        }
```
In `limit`: `self.move_to(c, &mut d, &c.ns, Arc::new(options), true, Some(c))`.

Why this is safe, by reading:
- Two collection locks at once: a commit takes them in the order of their ids, rename cannot. So the wait for the second has a limit, and on failure both are let go; no deadlock with commit or with a command that holds one and wants the other.
- Both locks are taken before the catalog, as in `drop_coll`. The second is taken without `gate::pass`, which is what gate.rs wants of a thread that already holds one.
- `$out` into its own source holds no lock on the source (`aside()` is true), so it does not wait for itself.
- The pointer check covers a target made or dropped between the look and the catalog lock.
- Cost: readers and writers of the target wait while the catalog is saved, as with `drop`.
- Do not instead set `old.drop` before `save`: a writer that is past the check would still log behind it, and a failed save would have to take it back.

Test for tests/bugs: 6 threads insert into `x` and note the ids answered ok, one inserts into `y` and renames it onto `x` with dropTarget, a few seconds. No entry of local.oplog.rs may lack `op` or `ns`, and every confirmed id must have an `i` entry. It failed on the first try on both programs. Then `streams.py --on set --seed 13`, and rename against transactions on both collections for deadlocks.

## Mixed versions
- What members send each other is unchanged (heartbeat, votes, pull, first copy, sessions, replset file): read, and run with old and new together.
- A set with an old member still has a10-1 in that member: a refused `create` in a majority transaction, then a step-down, and it copies nothing until it is restarted. If it is then elected, it waits for ever to catch up and the set has NO primary. Reproduced with three old members, and with old/new/old. That is the old bug, not the lane's; new members do not get stuck. Upgrade all members.

## Checked
- a10-1, a10-2: every place that replaces `kind`, also in prepare.rs. Prepared, Committed and Writes are kept. The early return in `pull::stream` goes back to `follow`, which chooses again; nothing is applied. `doomed` is always taken.
- a12-1: read before it changes anything, reason before the flag, no new locks. Cluster parameters untouched.
- a09-9: `update()` writes first; all call sites hold the state lock throughout; `stand` still gives up when the write fails; `adopt` and `reign` by hand.
- a09-2: `check()` is reached by `parse` and `replSetReconfig` only; the order of errors in `parse` is the same.
- a10-5, a09-1, a09-3, a10-3, a09-15, a10-8 (`Names`), a02-6: read, no difference found.
- Splits (6ac6272): lines of all files before and after compared with their whitespace. Only `use`, `mod`, headers and visibility differ.
- The lane's 7 server tests: BUG on the old program, fixed on the new one.
- Three members under load for 45 s each (majority inserts, `$inc` with retries, transactions over two collections, open transactions, a stream resumed every few seconds) with step-downs, kill -9 of the primary, a primary cut off (rollback), and emptied members (first copy). New only: 4 runs, with refused creates. Old and new mixed: 1 run with refused creates and 4 without. Nothing lost, no transaction halved, no `$inc` lost or doubled, members equal, no event missing, doubled or invented, no panic. The other mixed runs (4, 5, 6, 16) ended without a primary or with a member that no longer copied. Run 16's member states show the stuck old members; for 4 to 6 I conclude the same from the runs without refused creates.
- `streams.py --on three --seed 5`: fine.

## Not run
Transactions over several shards during a failover, tests/chaos, speed, the fix in 3.
