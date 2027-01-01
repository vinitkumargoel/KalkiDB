// The connections to one server, and which of them a command takes.
//
// Commands that are answered at once share a few connections: all that a program asks for in one turn of the event loop leaves in one
// write, and most of the answers come back in one too. That is what makes this package fast. But the server answers a connection's
// commands in their order, so a slow one would hold up all behind it. So there are three ways:
//
// - `shared`: for kinds of commands that have been quick so far. A kind is a command with a collection and the fields that it asks for.
// - `trial`: one connection for kinds that nobody knows yet, one command of each at a time.
// - `own`: a connection for each command, as in MongoDB's driver: for slow kinds, for what waits for something (transactions, other members,
//   the disk, news), and for whatever is large.
"use strict";
const { setTimeout, clearTimeout } = require("node:timers");
const BSON = require("bson");
const { Broken, open, now } = require("./line.js");

const PING = BSON.serialize({ ping: 1, $db: "admin" });
const PROVEN = 3; // so many quick answers in a row
const AGAIN = 1000; // milliseconds until a slow kind is tried once more
const SLOW = 2; // milliseconds beyond the way there and back
const BUSY = 25; // the same for a thread that was itself at work all the time, so that it can't tell whose fault it was
const MOST = 2000; // kinds
const TRIALS = 16; // of them at a time
const TURN = 32; // commands in a row for one shared connection: a write for few of them costs as much as one for many
const OPENING = 8; // connections at a time
const PAUSE = 1000; // milliseconds after one could not be opened

class Server {
  #settings;
  #shared = [];
  #trial;
  #turn = 0;
  #free = [];
  #queue = [];
  #opening = 0;
  #own = new Set();
  #kinds = new Map();
  #trip; // the quickest way there and back since the last beat, in milliseconds
  #used = false;
  #paused = 0;
  #later;
  #gone;
  gone = false; // new commands go elsewhere
  /** `line` is the first connection to it, `lost(server)` is called when no new one can be had. */
  constructor(line, settings, lost) {
    this.#settings = settings;
    this.#gone = lost;
    this.place = line.place;
    this.hello = line.hello;
    this.#trip = line.trip;
    this.#shared = Array.from({ length: settings.sharedConnections });
    this.#adopt(line);
    this.#own.add(line);
    this.#free.push(line);
  }
  /** Other members have to confirm writes, unless these say otherwise. */
  get isSet() { return this.hello.setName !== undefined; }
  /** It knows a write again that is sent twice. */
  get numbers() { return this.hello.logicalSessionTimeoutMinutes !== undefined && (this.isSet || this.hello.msg === "isdbgrid"); }
  get slowAfter() { return SLOW + 2 * this.#trip; }
  #adopt(line) {
    line.answered = (l, w) => { if (w.own) this.#give(l); };
    line.timed = (w, count, waited, idle) => {
      if (count === 1 && waited < this.#trip) this.#trip = waited;
      // (a wait that this thread slept through was the server's; one that it worked through may be its own)
      const slow = idle / count > this.slowAfter || waited / count > BUSY + 2 * this.#trip;
      if (w.kind && (!w.own || slow)) this.#learn(w, slow);
    };
    line.ended = (l) => this.#lose(l);
  }
  #learn({ kind }, slow) {
    if (slow) {
      kind.quick = 0;
      kind.until = now() + AGAIN;
    } else kind.quick++;
  }
  #lose(line) {
    const at = this.#shared.indexOf(line);
    if (at >= 0) this.#shared[at] = undefined;
    if (this.#trial === line) this.#trial = undefined;
    this.#own.delete(line);
    const free = this.#free.indexOf(line);
    if (free >= 0) this.#free.splice(free, 1);
    // when all are lost, the server is: who takes its place is for others to find out
    if (this.#lines.length) this.#more();
    else this.leave();
  }
  /** Sends a command and resolves to its answer. `kind`: what it is like, or undefined for one that needs a connection of its own.
   * `urgent`: others may be waiting for it, so it does not queue behind them. */
  ask(command, list, kind, urgent, signal) {
    this.#used = true;
    return new Promise((yes, no) => {
      if (signal?.aborted) return no(signal.reason);
      const w = { yes, no, own: false, kind: undefined };
      if (signal) {
        const stop = () => {
          const at = this.#queue.findIndex((q) => q.w === w);
          if (at >= 0) this.#queue.splice(at, 1);
          clearTimeout(w.timer);
          no(signal.reason);
        };
        w.yes = (r) => { signal.removeEventListener("abort", stop); yes(r); };
        w.no = (e) => { signal.removeEventListener("abort", stop); no(e); };
        signal.addEventListener("abort", stop, { once: true });
      }
      if (kind !== undefined) {
        let k = this.#kinds.get(kind);
        if (!k) {
          if (this.#kinds.size >= MOST) this.#kinds.clear();
          this.#kinds.set(kind, (k = { quick: 0, until: 0, trying: false }));
        }
        w.kind = k;
        if (k.quick >= PROVEN) {
          const line = this.#share();
          if (line) return line.ask(w, command, list, true);
        } else if (!k.trying && (k.until === 0 || k.until < now())) {
          const line = this.#try();
          if (line) {
            k.trying = true;
            const { yes, no } = w;
            w.yes = (r) => { k.trying = false; yes(r); };
            w.no = (e) => { k.trying = false; no(e); };
            return line.ask(w, command, list, true);
          }
        }
      }
      w.own = true;
      const line = this.#free.pop();
      if (line) return line.ask(w, command, list);
      this.#queue[urgent ? "unshift" : "push"]({ w, command, list, urgent });
      const { waitQueueTimeoutMS: most } = this.#settings;
      if (most) {
        w.timer = setTimeout(() => {
          const at = this.#queue.findIndex((q) => q.w === w);
          if (at >= 0) this.#queue.splice(at, 1)[0].w.no(Object.assign(new Error(`all ${this.#settings.maxPoolSize} connections were busy for ${most} ms`), { full: true }));
        }, most);
      }
      this.#more();
    });
  }
  /** A shared connection on which nothing stands still, or undefined. */
  #share() {
    const n = this.#shared.length;
    const first = Math.floor(this.#turn / TURN) % n;
    for (let i = 0; i < n; i++) {
      const at = (first + i) % n;
      const line = this.#shared[at];
      if (!line) this.#fill(at);
      else if (line !== Server.OPENING && line.late <= this.slowAfter + BUSY) {
        this.#turn = i ? at * TURN + 1 : (this.#turn + 1) % (n * TURN);
        return line;
      }
    }
  }
  #try() {
    if (!this.#trial) this.#fill(-1);
    else if (this.#trial !== Server.OPENING && this.#trial.length < TRIALS && this.#trial.late <= this.slowAfter) return this.#trial;
  }
  static OPENING = Symbol("opening");
  /** Opens a shared connection. Until it is there, commands take the other ways. */
  #fill(at) {
    if (this.gone || now() < this.#paused) return;
    const put = (l) => { if (at < 0) this.#trial = l; else this.#shared[at] = l; };
    put(Server.OPENING);
    this.#open().then((line) => {
      put(line.closed ? undefined : line);
    }, () => put(undefined));
  }
  async #open() {
    let line;
    try {
      line = await open(this.place, this.#settings);
    } catch (e) {
      this.#paused = now() + PAUSE;
      throw e;
    }
    if (!line.proven) {
      line.close();
      this.#paused = now() + PAUSE;
      throw new Error("the server says that it is an arbiter");
    }
    if (this.gone) {
      line.close();
      throw new Error("the server is no longer in use");
    }
    this.#adopt(line);
    return line;
  }
  /** Opens connections for those that wait for one. */
  #more() {
    const { maxPoolSize } = this.#settings;
    if (this.gone) return this.#turnAway();
    if (now() < this.#paused) {
      if (this.#queue.length) this.#later ??= setTimeout(() => { this.#later = undefined; this.#more(); }, PAUSE).unref();
      return;
    }
    while (this.#opening < Math.min(OPENING, this.#queue.length) && (this.#own.size + this.#opening < maxPoolSize || this.#queue[this.#opening].urgent)) {
      this.#opening++;
      this.#open().then((line) => {
        this.#opening--;
        this.#own.add(line);
        this.#give(line);
        this.#more();
      }, (e) => {
        this.#opening--;
        // it may have no room for more: those that wait can still have the ones that are there
        if (this.#own.size) this.#more();
        else this.leave(e);
      });
    }
  }
  #turnAway(e) {
    for (const { w } of this.#queue.splice(0)) {
      clearTimeout(w.timer);
      w.no(new Broken(e?.message ?? "the server is no longer in use", false, e));
    }
  }
  /** A connection of the third way has nothing to do. */
  #give(line) {
    const q = this.#queue.shift();
    if (q) {
      clearTimeout(q.w.timer);
      line.ask(q.w, q.command, q.list);
    } else if (this.gone || this.#own.size > this.#settings.maxPoolSize) line.close();
    else this.#free.push(line);
  }
  get #lines() { return [...this.#shared, this.#trial, ...this.#own].filter((l) => l && l !== Server.OPENING); }
  /** New commands go elsewhere from now on; those that are on their way still get their answers. */
  leave(e) {
    if (this.gone) return;
    this.gone = true;
    this.#turnAway(e);
    for (const l of this.#lines) {
      if (!l.length) l.close();
      else {
        const { answered } = l;
        l.answered = (l, w) => { answered(l, w); if (!l.length) l.close(); };
      }
    }
    this.#gone(this);
  }
  /** Ends all at once. */
  end(e) {
    this.leave(e);
    for (const l of this.#lines) l.close(e);
  }
  /** From time to time: how long is the way by now? */
  beat() {
    const line = this.#used && this.#free.pop();
    this.#used = false;
    if (!line) return;
    const began = now();
    line.ask({ own: true, no() {}, yes: () => (this.#trip = now() - began) }, PING);
  }
  /** Is there an answer that has been due for so long? */
  waits(ms) { return this.#lines.some((l) => l.late > ms); }
  /** Has anything come from it since then? */
  heard(since) { return this.#lines.some((l) => l.heard > since); }
  endLate(ms) { for (const l of this.#lines) if (l.late > ms) l.close(new Error(`no answer within ${ms} ms`)); }
}
module.exports = { Server };
