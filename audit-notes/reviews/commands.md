# Review: lane commands (base 3cbbbc2, HEAD affc9bd)

Read: all commits of the lane on cmd.rs + cmd/, net.rs + net/pool.rs, web.rs, embed.rs, lock.rs, and the code around them.

## Problems

1. **a11-4 does not work over HTTPS** - src/web.rs, `left()`. Reproduced with /tmp/new/kalkidb-3. medium
   - `peek` sees the TLS goodbye (close_notify) as input, so a browser that closes its tab properly over TLS counts as still there:
     fsync lock, insert through https /api/command, client sends its goodbye and closes, fsyncUnlock: the write is carried out.
     With a bare FIN (no goodbye) it is given up. Remote users, whose slots the finding is about, are the ones likely to use TLS.
     The code comment says it, the lane's report table only hints at it, and its list of behaviour changes says "is given up when the browser goes".
   - Fix: ask `poll()` with POLLRDHUP (as net.rs `event()` does with EPOLLRDHUP for this very reason) instead of `peek`. It also
     makes switching the socket to non-blocking and back needless. Add the TLS case to tests/bugs/dashboard_left.py.

2. **killCursors can judge a foreign cursor by the caller's own namespace** - src/cmd/cursors.rs, `foreign`, `run.or(kept)`. Traced, not hit in 9189 tries over 20 s. low
   - If the cursor lies in the table and is someone else's (kept.0), but the running getMore for that id is the caller's own (it is
     about to be refused, but is in `ops` with the namespace the caller wrote), `run` wins and its namespace is checked. Who has killAnyCursor on
     database a alone could so kill a cursor of b, by sending getMore {id, collection: "c", $db: "a"} at the same moment.
   - Fix: check the namespace of the one that is foreign: `kept.filter(|k| k.0).or(run.filter(|r| r.0)).map(|x| x.1)`.

## Older than the lane, in its files

3. **A j:true write can be answered before it is on disk** - src/net.rs, `event()`: `if ev & EPOLLOUT != 0 { return self.drain(fd) }`, and `drain()` doesn't look at
   `c.wait`. Reproduced in the new build (4 of 4) and the old one (3 of 4). high for what it promises, rare in practice; not in the audit's findings.
   - Order of events: earlier replies of a pipeline fill the socket (flush() asks for EPOLLOUT); a later command of the same batch runs on the pool and
     lands with `c.wait` = its position; the client reads; EPOLLOUT -> drain() sends the parked reply too. With fdatasync slowed to 3 s, the
     reply came at once instead of after 3 s. Steps: find of 3 MB, unread; then in one send 18 finds of 200 KB + aggregate [$match, $set, $merge]
     with writeConcern {w: 1, j: true}; wait 0.5 s; read.
   - With `c.owes` drain() does return, but EPOLLOUT stays on, so the loop spins until the members have the write (traced).
   - Fix, in `event()` before that drain: `if c.wait > 0 || c.owes.is_some() { c.muted = true; return self.events(fd, 0); }`.
     unpark() and settle() drain afterwards, which switches the events on again. Keep the check out of drain()'s callers that have set wait to 0.

## Checked and found right

- a11-1: every place that adds to or drains `c.out` (consume late/owes, land, look_again Done/Owes, settle, unpark, drain, flush), `by` is taken after queue_held, `wrote` goes along, a
  command that sleeps again leaves the held reply to flush(). No re-entry into flush().
  Stress: 8 connections (and 1), pipelines of 1-40 mixed commands, 25 s each, alone and in a replica set, w:1 / j / majority, change streams: 400,000
  replies in order, 160,000 acknowledged inserts all there after kill -9. The old build fails the same program.
- a11-2: cleared before and read once after handle(); Done, Owes, Packs. Close closes. The lags() wait itself was traced, not provoked.
- a11-3; exhaust (`has`/`sess.next`) and BACKLOG are untouched by the change.
- a01-1: root, right on a, owner, names other database: as the lane's test says. No lock is held while the rights are looked up. need()'s text is the same.
- a11-6: compared field by field: net local = loopback address, met false; web false/true; afar true/true; embed true/false; net shares `gone` with its Conn; agents::own goes through web::session.
- a22-9: entry, index, code and message stay; first entry keeps its details.
- a01-2, a01-3, a11-5 (the one other `Reading` counts too, nothing forgets a guard), a12-4 as traced.
- 36 commands with wrong and right input, old against new build: same answers (aggregate without pipeline still says 40414).
- Splits of cmd.rs and net.rs: sorted lines are the same but for `mod`, `use`, `//!`, `pub(super)` and one banner comment.
- The lane's test programs: all pass with the new build; all fail with the old one but insert_dropped_view, a race that did not show in this one run.

Not run: cargo, router/cluster, embedded build.
