// One connection to a server. Commands leave in the order in which they are given and the answers come back in the same, so there is no need
// to wait for one answer before the next command goes.
"use strict";
const net = require("node:net");
const tls = require("node:tls");
const os = require("node:os");
const crypto = require("node:crypto");
const { promisify } = require("node:util");
const { performance } = require("node:perf_hooks");
const { setImmediate, setTimeout, clearTimeout } = require("node:timers"); // the real ones, also where tests put others in their place
const BSON = require("bson");
const { split } = require("./address.js");
const { version } = require("./package.json");

const MESSAGE = 2013; // OP_MSG
const HEAD = 21; // the header, the flags, and the kind of the first section
const LARGEST = 48_000_000 + 65_536; // of an answer
const JOIN = 256 * 1024; // what is copied into one piece before it is sent; more goes in the pieces that there are
const now = performance.now.bind(performance);
/** How long this thread has had nothing to do so far, in milliseconds. */
const idle = performance.eventLoopUtilization ? () => performance.eventLoopUtilization().idle : now;

/** The connection is gone, so no answer will come. `sent`: the command may have reached the server. */
class Broken extends Error {
  constructor(message, sent, cause) {
    super(message, { cause });
    this.sent = sent;
  }
}

class Line {
  #socket;
  #out = [];
  #size = 0;
  #planned = false;
  #later = () => this.#send();
  #waiting = []; // who waits for an answer; those before #first have theirs
  #first = 0;
  #sent = 0; // so many of all have left
  #given = 0;
  #answered = 0;
  #parts; // of an answer that is not all here yet
  #have = 0;
  #need = 0;
  #idle = 0; // of this thread, when the server last had something new to do
  since = 0; // and when that was
  heard = 0; // when anything last came
  closed = false;
  /** Its owner may set `answered(line, waiter)`, `timed(waiter, count, waited, idle)` and `ended(line)`: told of each answer, of how long it
   * took for `count` that came together, with the first of them, and that the connection is gone. */
  constructor(socket) {
    this.#socket = socket;
    socket.on("data", (d) => this.#take(d));
    socket.on("error", (e) => this.close(e));
    socket.on("close", () => this.close());
  }
  /** How many answers are still to come. */
  get length() { return this.#waiting.length - this.#first; }
  /** For how many milliseconds an answer has been due. */
  get late() { return this.#sent > this.#first ? now() - this.since : 0; }
  /** Sends a command, which is BSON already, with a list of documents of it. `w.yes` gets the answer as BSON, `w.no` a Broken. */
  ask(w, command, list, soon) {
    if (this.closed) return w.no(new Broken("the connection is closed", false));
    const head = Buffer.allocUnsafe(HEAD);
    let size = HEAD + command.length;
    if (list) {
      const name = Buffer.allocUnsafe(6 + list.name.length); // only ASCII
      let much = name.length - 1;
      for (const d of list.docs) much += d.length;
      name[0] = 1;
      name.writeInt32LE(much, 1);
      name.latin1Write(list.name, 5);
      name[name.length - 1] = 0;
      size += 1 + much;
      this.#out.push(head, command, name, ...(list.docs.length < 100 ? list.docs : [Buffer.concat(list.docs)]));
    } else this.#out.push(head, command);
    head.writeInt32LE(size, 0);
    head.writeInt32LE((this.#given = (this.#given + 1) | 0), 4);
    head.writeInt32LE(0, 8);
    head.writeInt32LE(MESSAGE, 12);
    head.writeInt32LE(0, 16);
    head[20] = 0;
    this.#size += size;
    this.#waiting.push(w);
    if (!soon) this.#send();
    else if (!this.#planned) {
      this.#planned = true;
      setImmediate(this.#later); // with all that others ask for in this turn of the event loop
    }
  }
  #send() {
    this.#planned = false;
    if (this.closed || !this.#out.length) return;
    if (this.#sent === this.#first) this.#mark();
    const [out, size] = [this.#out, this.#size];
    this.#out = [];
    this.#size = 0;
    this.#sent = this.#waiting.length;
    if (size <= JOIN) this.#socket.write(Buffer.concat(out, size));
    else {
      this.#socket.cork();
      for (const p of out) this.#socket.write(p);
      this.#socket.uncork();
    }
  }
  #mark() {
    this.since = now();
    this.#idle = idle();
  }
  #take(d) {
    this.heard = now();
    if (this.#parts) {
      this.#parts.push(d);
      this.#have += d.length;
      if (this.#have < this.#need) return;
      d = Buffer.concat(this.#parts, this.#have);
      this.#parts = undefined;
    }
    let at = 0, n = 0;
    // whoever is first in what comes together is the one for whom it took so long
    let first, count = 0;
    const [since, was] = [this.since, this.#idle];
    while (d.length - at >= 4) {
      n = d.readInt32LE(at);
      if (n < HEAD + 5 || n > LARGEST) return this.close(new Error("the answer is not of MongoDB's protocol"));
      if (d.length - at < n) break;
      const w = this.#waiting[this.#first];
      if (!w || this.#first >= this.#sent || d.readInt32LE(at + 12) !== MESSAGE || d.readInt32LE(at + 8) !== ((this.#answered = (this.#answered + 1) | 0))) return this.close(new Error("an answer came that nobody asked for"));
      this.#waiting[this.#first++] = undefined;
      first ??= w;
      count++;
      const end = at + n - (d[at + 16] & 1 ? 4 : 0); // a checksum
      this.answered?.(this, w);
      w.yes(d.subarray(at + HEAD, end));
      at += n;
    }
    if (at < d.length) {
      this.#parts = [at ? d.subarray(at) : d];
      this.#have = d.length - at;
      this.#need = this.#have < 4 ? 4 : n;
    }
    if (this.#first > 1024 && this.#first * 2 > this.#waiting.length) {
      this.#waiting = this.#waiting.slice(this.#first);
      this.#sent -= this.#first;
      this.#first = 0;
    }
    this.#mark();
    if (count) this.timed?.(first, count, this.since - since, this.#idle - was);
  }
  close(why) {
    if (this.closed) return;
    this.closed = true;
    this.#socket.destroy();
    const [waiting, first, sent] = [this.#waiting, this.#first, this.#sent];
    this.#waiting = [];
    this.#first = this.#sent = 0;
    this.#out = [];
    this.#parts = undefined;
    this.ended?.(this, why);
    for (let i = first; i < waiting.length; i++) waiting[i].no(new Broken(why?.message ?? "the server closed the connection", i < sent, why));
  }
  /** One command and its answer, outside of any order of others. An error of the server is an error here. */
  async command(command, list) {
    const r = BSON.deserialize(await new Promise((yes, no) => this.ask({ yes, no }, BSON.serialize(command), list)));
    if (Number(r.ok) !== 1) throw Object.assign(new Error(r.errmsg), { reply: r });
    return r;
  }
}

// ---- opening one ----

const reach = (place, { secure }) => {
  const { host, port } = split(place);
  const s = secure ? tls.connect({ host, port, ...(net.isIP(host) ? {} : { servername: host }), ...secure }) : net.connect({ host, port });
  s.setNoDelay(true);
  s.setKeepAlive(true, 120_000);
  return s;
};
const hash = (kind, ...parts) => parts.reduce((h, p) => h.update(p), crypto.createHash(kind)).digest();
const hmac = (kind, key, text) => crypto.createHmac(kind, key).update(text).digest();
const pbkdf2 = promisify(crypto.pbkdf2);
/** Signs in by SCRAM (RFC 5802): the password does not go over the wire, and the server has to prove that it knows the user too. */
const signIn = async (line, { user, password, authSource, authMechanism, salted }, offered) => {
  const mechanism = authMechanism ?? (offered && !offered.includes("SCRAM-SHA-256") && offered.includes("SCRAM-SHA-1") ? "SCRAM-SHA-1" : "SCRAM-SHA-256");
  const [kind, length] = mechanism === "SCRAM-SHA-1" ? ["sha1", 20] : ["sha256", 32];
  const nonce = crypto.randomBytes(24).toString("base64");
  const start = `n=${user.replaceAll("=", "=3D").replaceAll(",", "=2C")},r=${nonce}`;
  const say = (command, text) => line.command({ ...command, payload: new BSON.Binary(Buffer.from(text)), $db: authSource });
  const fields = (r) => Object.fromEntries(Buffer.from(r.payload.buffer).toString().split(",").map((f) => [f[0], f.slice(2)]));
  const first = await say({ saslStart: 1, mechanism, options: { skipEmptyExchange: true } }, `n,,${start}`);
  const { r: both, s: salt, i } = fields(first);
  const rounds = Number(i);
  if (!both?.startsWith(nonce) || both.length === nonce.length || !salt || !(rounds >= 4096 && rounds <= 10_000_000)) throw new Error("the server's part of the sign-in makes no sense");
  // the slow part is the same for every connection
  const key = `${kind} ${salt} ${rounds}`;
  if (!salted.has(key)) {
    const secret = kind === "sha1" ? hash("md5", `${user}:mongo:${password}`).toString("hex") : password.normalize("NFKC");
    salted.set(key, pbkdf2(secret, Buffer.from(salt, "base64"), rounds, length, kind));
  }
  const mine = await salted.get(key);
  const clientKey = hmac(kind, mine, "Client Key");
  const without = `c=biws,r=${both}`;
  const all = `${start},${Buffer.from(first.payload.buffer)},${without}`;
  const signature = hmac(kind, hash(kind, clientKey), all);
  const last = await say({ saslContinue: 1, conversationId: first.conversationId }, `${without},p=${clientKey.map((b, i) => b ^ signature[i]).toString("base64")}`);
  const proof = Buffer.from(fields(last).v ?? "", "base64");
  const right = hmac(kind, hmac(kind, mine, "Server Key"), all);
  if (proof.length !== right.length || !crypto.timingSafeEqual(proof, right)) throw new Error("the server could not prove that it knows this user");
  if (!last.done) await say({ saslContinue: 1, conversationId: first.conversationId }, "");
};
/** A connection that is ready for commands. `line.hello` is what the server says about itself, `line.trip` how long that took. */
const open = (place, settings, most = settings.connectTimeoutMS) => {
  const socket = reach(place, settings);
  const line = new Line(socket);
  line.place = place;
  // somebody took the connection, and then ended it: so the server is there, but has no room for more, say
  let met = false, late = false;
  socket.once("connect", () => (met = true));
  const timer = most ? setTimeout(() => {
    late = true;
    line.close(new Error(`no answer within ${Math.round(most)} ms`));
  }, most) : undefined;
  return (async () => {
    try {
      await new Promise((yes, no) => {
        socket.once(settings.secure ? "secureConnect" : "connect", yes);
        socket.once("error", no);
        line.ended = (_, why) => no(why ?? new Error("the server closed the connection"));
        if (line.closed) no(new Error("the connection is closed"));
      }).catch((e) => { throw new Broken(e.message || e.code || "no connection", false, e); });
      const about = { driver: { name: "kalkidb-client", version }, os: { type: os.type(), architecture: process.arch }, platform: `Node.js ${process.version}`, ...(settings.appName ? { application: { name: settings.appName } } : {}) };
      const began = now();
      line.hello = await line.command({ hello: 1, helloOk: true, client: about, ...(settings.user === undefined ? {} : { saslSupportedMechs: `${settings.authSource}.${settings.user}` }), $db: "admin" });
      line.trip = now() - began;
      // (an arbiter has no users. It can't show that it is the server it says it is either, so it gets no commands: see `proven`)
      line.proven = settings.user === undefined || !line.hello.arbiterOnly;
      if (settings.user !== undefined && line.proven) await signIn(line, settings, line.hello.saslSupportedMechs);
      return line;
    } catch (e) {
      line.close(e);
      e.met = met && !late;
      throw e;
    } finally {
      clearTimeout(timer);
      line.ended = undefined;
    }
  })();
};
module.exports = { Line, Broken, open, now };
