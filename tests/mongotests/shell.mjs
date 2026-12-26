// A test shell that runs MongoDB's own server tests (jstests) on any server that speaks the protocol.
//
// MongoDB's tests are written for its `mongo` test shell, a C++ program around a JavaScript engine. Most of that shell is
// JavaScript that comes with MongoDB's source code; it is loaded from there at run time (MONGO_SOURCE) and never copied here. This file is our
// own version of the part that is C++: types, connections, processes, threads.
//
//   MONGO_SOURCE=/path/to/mongo node --experimental-vm-modules --stack-size=4000 shell.mjs --port 27017 [--eval code] [file.js ...]
import {Worker, MessageChannel, receiveMessageOnPort, isMainThread, workerData} from "node:worker_threads";
import {Buffer} from "node:buffer";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import vm from "node:vm";
import * as B from "./bson.mjs";

const {process, URL} = globalThis, env = {...process.env}, SOURCE = env.MONGO_SOURCE, here = import.meta.filename, exec = process.execPath, flags = ["--experimental-vm-modules", "--no-warnings", "--stack-size=4000"];
const VERSION = env.MONGO_SHELL_VERSION ?? "9.0.9", G = globalThis;
let codes = {};
const fail = (code, msg) => Object.assign(new Error(msg), {code: typeof code == "number" ? code : codes[code]});
const say = (s) => { const b = Buffer.from(s + "\n"); for (let at = 0; at < b.length;) try { at += fs.writeSync(1, b, at); } catch (e) { if (e.code != "EAGAIN") throw e; } };

// ---- Waiting for the other thread
const shared = isMainThread ? {latches: new Int32Array(new SharedArrayBuffer(4096)), next: new Int32Array(new SharedArrayBuffer(4))} : workerData.shared;
const flag = new Int32Array(new SharedArrayBuffer(4)), channel = new MessageChannel();
const io = new Worker(new URL("./io.mjs", import.meta.url), {workerData: {port: channel.port2, flag}, transferList: [channel.port2], stdout: false}); io.unref(); channel.port1.unref();
function ask(m) {
    Atomics.store(flag, 0, 0); channel.port1.postMessage(m); Atomics.wait(flag, 0, 0);
    let r; while (!(r = receiveMessageOnPort(channel.port1))) Atomics.wait(flag, 0, 2, 1);
    r = r.message;
    if (r.error) throw fail(r.error == "host" ? "HostNotFound" : r.error == "network" ? "HostUnreachable" : 1, r.message);
    return r;
}
const pause = new Int32Array(new SharedArrayBuffer(4)), sleep = (ms) => { if (ms > 0) Atomics.wait(pause, 0, 0, Number(ms)); };

// ---- One connection to one server
let request = 1;
class Link {
    constructor(host, api, app) {
        const at = host.startsWith("/") || host.includes("%2F") ? {path: decodeURIComponent(host)} : (() => { const i = host.lastIndexOf(":"); return i > 0 && !host.endsWith("]") ? {host: host.slice(0, i).replace(/^\[|\]$/g, ""), port: +host.slice(i + 1)} : {host, port: 27017}; })();
        if (at.host == "localhost") at.host = "127.0.0.1";
        this.host = host.startsWith("/") || host.includes("%2F") ? decodeURIComponent(host) : `${host.includes(":") ? host : host + ":27017"}`; this.api = api;
        try { this.id = ask({op: "open", timeout: 20000, ...at}).id; }
        catch (e) { throw fail(e.code == codes.HostNotFound ? "HostNotFound" : "HostUnreachable", `couldn't connect to server ${this.host}, connection attempt failed: ${e.code == codes.HostNotFound ? "HostNotFound" : "SocketException"}: ${e.message}`); }
        this.hello = this.run("admin", {hello: 1, client: {application: {name: app ?? "MongoDB Shell"}, driver: {name: "MongoDB Internal Client", version: VERSION}, os: {type: "Linux", name: "Linux", architecture: "x86_64", version: "1"}}});
        if (!this.hello.ok) throw fail(this.hello.code, this.hello.errmsg);
    }
    message(db, cmd, more = 0) {
        const body = B.encode(cmd), id = Buffer.byteLength(db), head = Buffer.alloc(21); let tail = [Buffer.from([0])];
        const extra = [Buffer.from("\x02$db\0", "latin1"), Buffer.alloc(4), Buffer.from(db + "\0")]; extra[1].writeInt32LE(id + 1);
        if (Object.hasOwn(cmd, "$db")) extra.length = 0;
        if (this.api?.version && !Object.hasOwn(cmd, "apiVersion") && Object.keys(cmd)[0] != "getMore") { const a = {apiVersion: this.api.version}; if (this.api.strict !== undefined) a.apiStrict = this.api.strict; if (this.api.deprecationErrors !== undefined) a.apiDeprecationErrors = this.api.deprecationErrors; extra.push(B.encode(a).subarray(4, -1)); }
        const data = Buffer.concat([head, body.subarray(0, -1), ...extra, ...tail]);
        data.writeInt32LE(data.length, 0); data.writeInt32LE(request++, 4); data.writeInt32LE(2013, 12); data.writeInt32LE(more, 16); data.writeInt32LE(data.length - 21, 21);
        if (data.length > 48000000 + 16 * 1024 * 1024) throw fail("BSONObjectTooLarge", "message too large"); return data;
    }
    run(db, cmd, reply = true) {
        if (this.dead) throw fail("HostUnreachable", `network error while attempting to run command '${Object.keys(cmd)[0]}' on host '${this.host}' `);
        try {
            const {data} = ask({op: "send", id: this.id, data: this.message(db, cmd, reply ? 0 : 2), reply}); if (!reply) return {ok: 1};
            return B.decode(Buffer.from(data.buffer, data.byteOffset, data.length), 21);
        } catch (e) {
            if (e.code != codes.HostUnreachable) throw e; this.close();
            throw fail("HostUnreachable", `network error while attempting to run command '${Object.keys(cmd)[0]}' on host '${this.host}' : SocketException: ${e.message}`);
        }
    }
    close() { if (!this.dead) { this.dead = true; ask({op: "close", id: this.id}); } }
}

// ---- Connection strings
function parseURI(s) {
    const wrong = (m) => fail("FailedToParse", m); let user, password, rest = s, options = {}, database = "", set = "";
    if (s.startsWith("mongodb+srv://")) throw wrong("mongodb+srv is not supported here");
    if (s.startsWith("mongodb://")) {
        rest = s.slice(10); const q = rest.indexOf("?"); let query = ""; if (q >= 0) { query = rest.slice(q + 1); rest = rest.slice(0, q); }
        const slash = rest.indexOf("/"); if (slash >= 0) { database = decodeURIComponent(rest.slice(slash + 1)); rest = rest.slice(0, slash); } else if (q >= 0) throw wrong(`URI must contain slash delimiter between hosts and options for mongodb:// URL: ${s}`);
        const at = rest.lastIndexOf("@"); if (at >= 0) { const [u, ...p] = rest.slice(0, at).split(":"); user = decodeURIComponent(u); if (p.length) password = decodeURIComponent(p.join(":")); rest = rest.slice(at + 1); if (!user) throw wrong(`User must be provided if password is given`); }
        for (const kv of query.split("&").filter(Boolean)) { const i = kv.indexOf("="); if (i < 1) throw wrong(`Missing a key/value pair in the options for mongodb:// URL: ${s}`); options[decodeURIComponent(kv.slice(0, i))] = decodeURIComponent(kv.slice(i + 1)); }
        if (/[\/\\ "$.]/.test(database)) throw wrong(`Database name cannot have reserved characters for mongodb:// URL: ${s}`);
    } else if (rest.includes("/") && !rest.startsWith("/")) [set, rest] = [rest.slice(0, rest.indexOf("/")), rest.slice(rest.indexOf("/") + 1)];
    const low = Object.fromEntries(Object.entries(options).map(([k, v]) => [k.toLowerCase(), v])), hosts = rest.split(",").filter(Boolean);
    if (!hosts.length) throw wrong(`No server(s) specified in ${s}`);
    for (const h of hosts) { const m = /:([^:\]]*)$/.exec(h); if (m && !/^\d+$/.test(m[1]) || m && (+m[1] > 65535 || +m[1] == 0)) throw wrong(`Port number ${m[1]} is not valid`); }
    return {user, password, hosts, options, low, database, set: low.replicaset ?? set};
}
G.MongoURI = function MongoURI(uri) {
    if (arguments.length != 1) throw fail("BadValue", "MongoURI needs 1 argument"); if (typeof uri != "string") throw fail("BadValue", "uri must be a string");
    const p = parseURI(uri), o = this instanceof MongoURI ? this : Object.create(MongoURI.prototype); o.uri = uri; if (p.user !== undefined) o.user = p.user; if (p.password !== undefined) o.password = p.password;
    return Object.assign(o, {options: p.options, database: p.database, isValid: true, setName: p.set, servers: p.hosts.map((h) => { const m = /^(.*):(\d+)$/.exec(h), host = decodeURIComponent(m ? m[1] : h); return {server: host.startsWith("/") ? host : `${host}:${m ? m[2] : 27017}`, host, ...(m ? {port: +m[2]} : {})}; })});
};
G.MongoURI.prototype.toString = function () { return this.uri; };

// ---- Mongo: a connection, or a replica set
const state = Symbol("connection");
const hidden = (o, k, value, writable = false) => Object.hasOwn(o, k) ? o : Object.defineProperty(o, k, {value, enumerable: false, writable, configurable: writable});
const Mongo = G.Mongo = function Mongo(uri = "127.0.0.1", _encrypted, options) {
    if (!new.target) return new Mongo(...arguments);
    const p = parseURI(String(uri)), api = options?.api;
    if (options !== undefined && (typeof options != "object" || !options)) throw fail(4938000, "the 'options' parameter to Mongo() must be an object");
    if ((api?.strict || api?.deprecationErrors) && !api.version) throw fail(4938002, "the 'api' option for Mongo() must include 'version' if it includes 'strict' or 'deprecationErrors'");
    if (p.low.tls == "true" || p.low.ssl == "true") throw fail("InvalidOptions", "this shell has no TLS");
    const s = {api, app: p.low.appname, set: p.set, seeds: p.hosts, links: new Map(), users: []}; hidden(this, state, s, true);
    if (p.set) primary(s, 15000); else { let err; for (const h of p.hosts) try { s.link = new Link(h, api, s.app); break; } catch (e) { err = e; } if (!s.link) throw err; }
    this.slaveOk = false; const servers = p.hosts.map((h) => /:\d+$/.test(h) || h.startsWith("/") || h.includes("%2F") ? decodeURIComponent(h) : h + ":27017");
    this.host = (p.set ? p.set + "/" : "") + servers.join(","); this.uri = String(uri); this.defaultDB = p.database || "test"; if (p.low.retrywrites) this._retryWrites = p.low.retrywrites == "true";
    if (p.user !== undefined && (p.password !== undefined || p.low.authmechanism == "MONGODB-X509")) this.auth({user: p.user, pwd: p.password, db: p.low.authsource ?? (p.database || "admin"), mechanism: p.low.authmechanism});
};
function linkTo(s, host) { let l = s.links.get(host); if (!l || l.dead) { l = new Link(host, s.api, s.app); for (const u of s.users) signIn(l, u); s.links.set(host, l); } return l; }
/** Finds the primary, waiting for an election if there is one. */
function primary(s, wait = 15000) {
    const end = Date.now() + wait; let err;
    for (;;) {
        for (const h of new Set([...s.hosts ?? [], ...s.seeds])) try {
            const l = linkTo(s, h), r = l.run("admin", {hello: 1}); if (r.setName != s.set) { err = fail("FailedToSatisfyReadPreference", `${h} is not a member of ${s.set}`); continue; }
            s.hosts = [...r.hosts ?? [], ...r.passives ?? []]; if (r.isWritablePrimary) return s.link = l;
        } catch (e) { err = e; }
        if (Date.now() > end) throw fail("FailedToSatisfyReadPreference", `Could not find host matching read preference { mode: "primary" } for set ${s.set}: ${err?.message ?? ""}`); sleep(100);
    }
}
function secondary(s, mode) {
    for (const h of s.hosts ?? []) try { const l = linkTo(s, h), r = l.run("admin", {hello: 1}); if (r.secondary || mode == "nearest" && r.isWritablePrimary) return l; } catch { /* the next one */ }
    if (mode == "secondary") throw fail("FailedToSatisfyReadPreference", `Could not find host matching read preference { mode: "secondary" } for set ${s.set}`); return primary(s);
}
const inside = (m) => { const s = m?.[state]; if (!s || s.closed) throw fail("BadValue", "Trying to get connection for closed Mongo object"); return s; };
const readers = new Set(["find", "aggregate", "count", "distinct", "listCollections", "listIndexes", "dbStats", "dbstats", "collStats", "collstats", "explain", "ping", "hello"]);
function route(s, cmd) {
    if (!s.set) return s.link; const mode = cmd.$readPreference?.mode, name = Object.keys(cmd)[0];
    if (name == "getMore" || name == "killCursors") { const l = s.cursors?.get(String(name == "getMore" ? cmd.getMore : cmd.cursors?.[0])); if (l && !l.dead) return l; }
    if (mode && mode != "primary" && mode != "primaryPreferred" && readers.has(name) && !cmd.txnNumber) return secondary(s, mode);
    return s.link && !s.link.dead ? s.link : primary(s);
}
/** Switches of MongoDB's own query engine, which tests set to try each of its ways to the same answer. A server without them answers alike. */
const knobs = new Map(), knob = /^(internal(?!QueryJavaScript|DocumentSource)|featureFlag|collectionClonerBatchSize|ttlMonitor|notablescanX|wiredTiger|logComponentVerbosity|traceExceptions|syncdelay|planCache)/;
function lenient(cmd, r) {
    const [name] = Object.keys(cmd), rest = Object.keys(cmd).filter((k) => k != name && !["lsid", "$db", "comment", "txnNumber", "$clusterTime", "$readPreference"].includes(k));
    if (!["setParameter", "getParameter"].includes(name) || !rest.length || !rest.every((k) => knob.test(k))) return r;
    if (name == "getParameter") return {...Object.fromEntries(rest.map((k) => [k, knobs.has(k) ? knobs.get(k) : k == "internalQueryFindCommandBatchSize" ? 101 : k.startsWith("featureFlag") ? {value: false, defaultValue: false} : 0])), ok: 1};
    const was = knobs.get(rest[0]) ?? 0; for (const k of rest) knobs.set(k, cmd[k]); return {was, ok: 1};
}
function send(m, db, cmd) {
    const s = inside(m);
    if (cmd.writeConcern?.w === 0) { route(s, cmd).run(db, cmd, false); return {ok: 1}; }
    const l = route(s, cmd); let r = l.run(db, cmd);
    if (env.MONGO_LENIENT && !r.ok) r = lenient(cmd, r);
    if (s.set) {
        if (r.cursor?.id && r.cursor.id.toString() != "NumberLong(0)") (s.cursors ??= new Map()).set(String(r.cursor.id), l);
        if ([10107, 13435, 11602, 189].includes(r.code)) { s.link = null; }
    }
    return r;
}
Object.assign(Mongo.prototype, {
    _runCommandImpl(db, cmd, options, token) {
        if (arguments.length < 4) throw fail("BadValue", "runCommand needs 4 args");
        if (typeof db != "string") throw fail("BadValue", "The database parameter to runCommand must be a string");
        if (typeof cmd != "object" || !cmd) throw fail("BadValue", "The cmdObj parameter to runCommand must be an object");
        if (typeof options != "number") throw fail("BadValue", "The options parameter to runCommand must be a number");
        if (options & 4 && !cmd.$readPreference) cmd = {...cmd, $readPreference: {mode: "secondaryPreferred"}};
        return hidden(hidden(send(this, db, cmd), "_mongo", this), "_commandObj", cmd);
    },
    find(cmd, pref, exhaust) {
        const c = {...cmd}, ns = String(cmd.find ?? ""), db = cmd.$db; delete c.$db; if (Object.keys(pref ?? {}).length) c.$readPreference = pref;
        return new Cursor(this, db, ns, c);
    },
    auth(p) { const s = inside(this); for (const l of s.set ? [s.link, ...s.links.values()] : [s.link]) if (l && !l.dead) signIn(l, p); s.users.push(p); return true; },
    logout(db) { const s = inside(this); s.users = s.users.filter((u) => (u.db ?? "admin") != db); return s.link.run(db, {logout: 1}); },
    close() { const s = inside(this); s.link?.close(); s.links.forEach((l) => l.close()); s.closed = true; },
    cursorHandleFromId(ns, id) { if (!(id instanceof B.NumberLong)) throw fail("BadValue", "2nd arg must be a NumberLong"); inside(this); return {zeroCursorId() {}}; },
    isReplicaSetConnection() { return !!inside(this).set; }, isReplicaSetMember() { return !!inside(this).link.hello.setName; }, isMongos() { return inside(this).link.hello.msg == "isdbgrid"; },
    isTLS() { return false; }, isGRPC() { return false; }, getApiParameters() { const a = inside(this).api ?? {}; return {...(a.version ? {apiVersion: a.version} : {}), ...(a.strict !== undefined ? {apiStrict: a.strict} : {}), ...(a.deprecationErrors !== undefined ? {apiDeprecationErrors: a.deprecationErrors} : {})}; },
    getMinWireVersion() { return inside(this).link.hello.minWireVersion; }, getMaxWireVersion() { return inside(this).link.hello.maxWireVersion; },
    _startSession() { return new Session(this); }, _markNodeAsFailed() {}, isAutoEncryptionEnabled() { return false; }, getAutoEncryptionOptions() {}, unsetAutoEncryption() { return true; },
    toggleAutoEncryption() { throw fail(7760001, "Auto encryption is not configured on this connection"); }, setAutoEncryption() { return false; }, getShellPort() { return 0; },
});
function signIn(l, p) {
    const user = p.user, db = p.db ?? p.userSource ?? "admin", bad = (r) => { if (!r.ok) throw fail(r.code, r.errmsg); return r; };
    let how = p.mechanism;
    if (how == "MONGODB-X509") return bad(l.run("$external", {authenticate: 1, mechanism: how, ...(user ? {user} : {})}));
    if (!how) { const m = l.run("admin", {hello: 1, saslSupportedMechs: `${db}.${user}`}).saslSupportedMechs ?? []; how = !m.length || m.includes("SCRAM-SHA-256") ? "SCRAM-SHA-256" : "SCRAM-SHA-1"; }
    if (!/^SCRAM-SHA-(1|256)$/.test(how)) throw fail("BadValue", `mechanism ${how} is not supported`);
    const h = how == "SCRAM-SHA-1" ? "sha1" : "sha256", pwd = h == "sha1" ? (p.digestPassword === false ? p.pwd : crypto.createHash("md5").update(`${user}:mongo:${p.pwd}`).digest("hex")) : String(p.pwd).normalize("NFKC");
    const bin = (s) => new B.BinData(0, Buffer.from(s).toString("base64")), str = (b) => Buffer.from(b.base64(), "base64").toString(), mac = (k, m) => crypto.createHmac(h, k).update(m).digest();
    const nonce = crypto.randomBytes(18).toString("base64"), first = `n=${String(user).replaceAll("=", "=3D").replaceAll(",", "=2C")},r=${nonce}`;
    let r = bad(l.run(db, {saslStart: 1, mechanism: how, payload: bin("n,," + first), options: {skipEmptyExchange: true}}));
    const server = str(r.payload), f = Object.fromEntries(server.split(",").map((x) => [x[0], x.slice(2)]));
    const salted = crypto.pbkdf2Sync(pwd, Buffer.from(f.s, "base64"), +f.i, h == "sha1" ? 20 : 32, h), key = mac(salted, "Client Key"), last = `c=biws,r=${f.r}`;
    const sign = mac(crypto.createHash(h).update(key).digest(), `${first},${server},${last}`), proof = Buffer.from(key.map((x, i) => x ^ sign[i])).toString("base64");
    r = bad(l.run(db, {saslContinue: 1, conversationId: r.conversationId, payload: bin(`${last},p=${proof}`)}));
    while (!r.done) r = bad(l.run(db, {saslContinue: 1, conversationId: r.conversationId, payload: bin("")}));
}
class Session {
    constructor(m) { this.m = m; this.id = {id: G.UUID()}; this.n = 0n; this.s = "inactive"; }
    getId() { return this.id; } getTxnState() { return this.s; } setTxnState(s) { this.s = s; } getTxnNumber() { return new B.NumberLong(this.n); } setTxnNumber(n) { this.n = BigInt(Number(n)); } incrementTxnNumber() { this.n++; }
    end() { try { if (this.m[state].link && !this.m[state].link.dead) this.m[state].link.run("admin", {endSessions: [this.id]}); } catch { /* it ends by itself */ } }
}
/** The cursor behind `find`. */
class Cursor {
    constructor(m, db, coll, cmd) {
        this.m = m; this.db = db; this.coll = coll; this.cmd = cmd; const r = send(m, db, cmd);
        if (!r.ok) throw Object.assign(fail(r.code, r.errmsg), r.errorLabels ? {errorLabels: r.errorLabels} : {}, {codeName: r.codeName});
        this.batch = r.cursor.firstBatch; this.at = 0; this.id = r.cursor.id; this.post = r.cursor; this.ns = r.cursor.ns ?? `${db}.${coll}`;
    }
    dead() { return !Number(this.id); }
    more() {
        const c = {getMore: this.id, collection: this.ns.slice(this.ns.indexOf(".") + 1)}, f = this.cmd;
        if (f.batchSize) c.batchSize = f.batchSize; if (f.tailable && f.awaitData && f.maxTimeMS) c.maxTimeMS = f.maxTimeMS;
        for (const k of ["lsid", "txnNumber", "autocommit", "$readPreference"]) if (Object.hasOwn(f, k)) c[k] = f[k];
        const r = send(this.m, this.ns.slice(0, this.ns.indexOf(".")), c);
        if (!r.ok) { this.id = new B.NumberLong(0); throw Object.assign(fail(r.code, r.errmsg), r.errorLabels ? {errorLabels: r.errorLabels} : {}); }
        this.batch = r.cursor.nextBatch; this.at = 0; this.id = r.cursor.id;
    }
    hasNext() {
        while (this.at >= this.batch.length) { if (this.dead()) return false; this.more(); if (this.cmd.tailable) break; }
        return this.at < this.batch.length;
    }
    next() { if (this.at >= this.batch.length && !this.hasNext()) throw fail(13422, "DBClientCursor next() called but more() is false"); return this.batch[this.at++]; }
    objsLeftInBatch() { return this.batch.length - this.at; } getId() { return this.id; } readOnly() { return this; } isClosed() { return this.dead(); } hasMoreToCome() { return false; }
    close() { if (!this.dead()) { try { send(this.m, this.db, {killCursors: this.coll, cursors: [this.id], ...(this.cmd.lsid ? {lsid: this.cmd.lsid} : {})}); } catch { /* gone */ } this.id = new B.NumberLong(0); } this.batch = []; this.at = 0; }
}

// ---- Databases and collections, whose unknown fields are collections
const lookup = {get(o, k, self) {
    if (typeof k == "symbol" || k in o || k == "" || k[0] == "_" || typeof o.getCollection != "function" && typeof Object.getPrototypeOf(o)?.getCollection != "function") return Reflect.get(o, k, self);
    const c = self.getCollection(k); Object.defineProperty(o, k, {value: c, enumerable: false, configurable: true, writable: true}); return c;
}};
G.DB = function DB(mongo, name) {
    if (arguments.length != 2) throw fail("BadValue", "db constructor requires 2 arguments"); if (mongo === undefined || name === undefined) throw fail("BadValue", "db initializer called with undefined argument");
    if (!name || /[\/\\. "\0]/.test(name) || name.length > 63) throw fail("BadValue", `[${name}] is not a valid database name`);
    const o = Object.create(new.target?.prototype ?? DB.prototype); o._mongo = mongo; o._name = name; return new Proxy(o, lookup);
};
G.DBCollection = function DBCollection(mongo, db, short, full) {
    if (arguments.length != 4) throw fail("BadValue", "collection constructor requires 4 arguments"); if ([mongo, db, short, full].includes(undefined)) throw fail("BadValue", "collection constructor called with undefined argument");
    const o = Object.create(new.target?.prototype ?? DBCollection.prototype); Object.assign(o, {_mongo: mongo, _db: db, _shortName: short, _fullName: full}); return new Proxy(o, lookup);
};
G.DBQuery = function DBQuery(mongo, db, collection, ns, filter, projection, limit, skip, batchSize, options) {
    if (arguments.length < 4) throw fail("BadValue", "dbQuery constructor requires at least 4 arguments"); const num = (x) => typeof x == "number" || x instanceof B.NumberLong || x instanceof B.NumberInt ? x : 0, obj = (x) => typeof x == "object" ? x : null;
    const o = Object.assign(Object.create(new.target?.prototype ?? DBQuery.prototype), {_mongo: mongo, _db: db, _collection: collection, _ns: ns, _filter: obj(filter), _projection: obj(projection), _limit: num(limit), _skip: num(skip), _batchSize: num(batchSize), _options: num(options), _additionalCmdParams: {}, _cursor: null, _numReturned: 0});
    return new Proxy(o, {get(t, k, self) { return typeof k == "string" && /^\d+$/.test(k) && !(k in t) && typeof t.arrayAccess == "function" ? self.arrayAccess(+k) : Reflect.get(t, k, self); }});
};

// ---- Free functions
const both = (a, b) => typeof a == "object" && a && !Array.isArray(a) && typeof b == "object" && b && !Array.isArray(b) ? [B.encode(a), B.encode(b)] : [B.encode({"": a}), B.encode({"": b})];
const compare = (n, opts) => (...a) => { if (a.length != 2) throw fail("BadValue", `${n} needs 2 arguments`); return B.compareDocs(...both(...a), 0, 0, opts); };
function sameSets(a, b, opts = {names: true, unordered: false}) {
    if (!Array.isArray(a) || !Array.isArray(b)) throw fail(9422901, "expected arrays"); if (a.length != b.length) return false;
    const enc = (l) => l.map((x) => Buffer.from(B.encode(x))).sort((x, y) => B.compareDocs(x, y, 0, 0, opts)), x = enc(a), y = enc(b); return x.every((d, i) => B.compareDocs(d, y[i], 0, 0, opts) == 0);
}
function rough(v) {   // what MongoDB's fuzzer thinks equal: numbers of any type, to about 15 digits
    if (typeof v == "number" || v instanceof B.NumberLong || v instanceof B.NumberInt) { v = Number(v); return Number.isFinite(v) && v ? Number(v.toPrecision(12)) : v || 0; }
    if (v instanceof B.NumberDecimal) return rough(Number(v.toJSON().$numberDecimal)); if (Array.isArray(v)) return v.map(rough);
    if (v && typeof v == "object" && Object.getPrototypeOf(v) == Object.prototype) return Object.fromEntries(Object.keys(v).sort().map((k) => [k, rough(v[k])])); return v;
}
let seed = 1n;
const bytes = (x) => x instanceof B.BinData ? Buffer.from(x.base64(), "base64") : Buffer.from(String(x)), file = (f) => path.resolve(String(f));
const strict = (v) => { // MongoDB's own spelling of extended JSON
    if (v === undefined) return '{ "$undefined" : true }'; if (v instanceof Date) return `{ "$date" : ${isNaN(v) ? '{ "$numberLong" : "-9223372036854775808" }' : JSON.stringify(v.toISOString().replace("Z", "+00:00"))} }`;
    if (v instanceof RegExp) return `{ "$regex" : ${JSON.stringify(v.source)}, "$options" : ${JSON.stringify(v.flags)} }`; if (Array.isArray(v)) return v.length ? `[ ${v.map(strict).join(", ")} ]` : "[]";
    if (typeof v?.toJSON == "function") return strict(v.toJSON()); if (v && typeof v == "object") { const k = Object.keys(v); return k.length ? `{ ${k.map((x) => `${JSON.stringify(x)} : ${strict(v[x])}`).join(", ")} }` : "{}"; }
    if (typeof v == "number" && !Number.isFinite(v)) return Number.isNaN(v) ? "NaN" : String(v); return JSON.stringify(v);
};
function start(quiet, tag, a) {
    let env2 = env, args = a; if (a.length == 1 && a[0]?.args) { env2 = {...env, ...a[0].env}; args = a[0].args; }
    args = args.map(String); let name = path.basename(args[0]), cmd = args[0], rest = args.slice(1), kind = tag ?? "sh";
    if (/^mongo(-[\d.]+|-latest)?$/.test(name)) { cmd = exec; rest = [...flags, here, ...rest]; }
    else if (/^mongo[ds](-|$)/.test(name)) {
        if (/^mongo[ds]-\d/.test(name)) throw fail(1, `there is no ${name} here`);
        const p = JSON.parse(env[name.startsWith("mongod") ? "MONGOD" : "MONGOS"] ?? "null"); if (!p) throw fail(1, `no ${name} was given to this shell`);
        const i = rest.indexOf("--port"); kind = `${name.startsWith("mongod") ? "d" : "s"}${i >= 0 ? rest[i + 1] : ""}|`; [cmd, ...rest] = [...p, ...rest]; const j = args.indexOf("--port"); if (j >= 0) ports.byPort = +args[j + 1];
    } else if (/^mongo\w+$/.test(name) && env.MONGO_TOOLS) { const p = JSON.parse(env.MONGO_TOOLS); [cmd, ...rest] = [...p.map((x) => x.replace("{name}", name)), ...rest]; }
    const pid = ask({op: "start", cmd, args: rest, env: env2, tag: kind, quiet}).pid; if (ports.byPort) { ports.set(ports.byPort, pid); ports.byPort = 0; } return pid;
}
const ports = new Map(), pid = (n) => new B.NumberLong(n), wait = (p) => { const {code} = ask({op: "wait", pid: Number(p)}); return code; };
function stop(p, signal = 15) { p = Number(p); ask({op: "kill", pid: p, signal: Number(signal) || 15}); const c = wait(p); return c < 0 && Number(signal) != 9 ? c : c; }
const Threads = {
    init(fn, ...args) { hidden(this, "_t", {fn, args}, true); },
    start() {
        const t = this._t, out = new Int32Array(new SharedArrayBuffer(8)), {port1, port2} = new MessageChannel(); t.out = out; t.port = port1; if (t.w) throw fail("JSInterpreterFailure", "Thread already started");
        t.w = new Worker(new URL(`file://${here}`), {workerData: {shared, thread: {body: Uint8Array.from(B.encode({fn: t.fn, args: t.args})), port: port2, out}}, transferList: [port2]}); t.w.unref(); port1.unref();
    },
    join() { const t = this._t; if (!t.w) throw fail("JSInterpreterFailure", "Thread not running"); Atomics.wait(t.out, 0, 0); if (!t.done) { t.done = true; const m = receiveMessageOnPort(t.port)?.message; t.result = m ? B.decode(Buffer.from(m)) : {error: "the thread ended"}; if (t.result.error !== undefined) say(`js thread raised js exception: ${t.result.error}`); } },
    hasFailed() { this.join(); return this._t.result.error !== undefined; }, returnData() { this.join(); const r = this._t.result; if (r.error !== undefined) throw fail(r.code ?? "JSInterpreterFailure", r.error); return r.value; },
    currentStatus() { const e = this._t.done && this._t.result.error; return {code: e ? 139 : 0, reason: e || ""}; },
};
const latch = (d) => Number(d);
const Latches = {_new(n) { if (typeof n != "number" || n < 0) throw fail("JSInterpreterFailure", "argument must be a positive number"); const i = Atomics.add(shared.next, 0, 1); Atomics.store(shared.latches, i, n); return i; },
    _await(d) { for (let v; (v = Atomics.load(shared.latches, latch(d))) > 0;) Atomics.wait(shared.latches, latch(d), v); }, _countDown(d) { if (Atomics.load(shared.latches, latch(d)) > 0) Atomics.sub(shared.latches, latch(d), 1); Atomics.notify(shared.latches, latch(d)); }, _getCount: (d) => Atomics.load(shared.latches, latch(d))};
/** `benchRun`, one operation at a time. */
function bench(a) {
    const m = new Mongo(a.host), s = inside(m), end = Date.now() + 1000 * Number(a.seconds ?? 1), r = {note: "values per second", errCount: new B.NumberLong(0), trapped: "error: not implemented", totalOps: 0, findOne: 0, insert: 0, delete: 0, update: 0, query: 0, command: 0}; let n = 0, errors = 0;
    const pick = (v) => { // the few templates that tests use
        if (Array.isArray(v)) return v.map(pick); if (!v || typeof v != "object" || Object.getPrototypeOf(v) != Object.prototype) return v; const k = Object.keys(v)[0];
        if (k == "#RAND_INT") return v[k][0] + Math.floor(Math.random() * (v[k][1] - v[k][0])) * (v[k][2] ?? 1); if (k == "#SEQ_INT") { const q = v[k]; q.n = (q.n ?? -1) + 1; return q.start + (q.step ?? 1) * (q.mod ? q.n % q.mod : q.n); } if (k == "#RAND_STRING") return "x".repeat(v[k][0]);
        return Object.fromEntries(Object.entries(v).map(([x, y]) => [x, pick(y)]));
    };
    while (Date.now() < end) for (const o of a.ops) {
        const ns = o.ns ?? "", db = ns.slice(0, ns.indexOf(".")), c = ns.slice(ns.indexOf(".") + 1), q = pick(o.query ?? o.filter ?? {}), wc = o.writeCmd === false || !o.writeConcern ? {} : {writeConcern: o.writeConcern}; if (o.op == "nop") continue; let x;
        switch (o.op) {
            case "insert": x = send(m, db, {insert: c, documents: [o.doc].flat().map(pick), ...wc}); break; case "update": x = send(m, db, {update: c, updates: [{q, u: pick(o.update), upsert: !!o.upsert, multi: !!o.multi}], ...wc}); break;
            case "remove": case "delete": x = send(m, db, {delete: c, deletes: [{q, limit: o.multi === false ? 1 : 0}], ...wc}); break; case "command": x = send(m, ns, pick(o.command)); break; case "findOne": x = send(m, db, {find: c, filter: q, limit: 1, singleBatch: true}); break;
            case "find": case "query": { const cur = new Cursor(m, db, c, {find: c, filter: q, ...(o.limit ? {limit: o.limit} : {}), ...(o.batchSize ? {batchSize: o.batchSize} : {})}); while (cur.hasNext()) cur.next(); x = {ok: 1}; break; } default: throw fail("BadValue", `benchRun can't do ${o.op}`);
        }
        n++; const k = {remove: "delete", find: "query"}[o.op] ?? o.op; r[k]++; if (!x.ok || x.writeErrors) errors++;
        if (o.check) { const f = typeof o.check == "function" ? o.check : (0, eval)(`(${o.check})`); f(x); }
    }
    const sec = Number(a.seconds ?? 1); for (const k of ["findOne", "insert", "delete", "update", "query", "command"]) r[k] /= sec; r.totalOps = new B.NumberLong(n); r["totalOps/s"] = n / sec; r.errCount = new B.NumberLong(errors); s.link?.close(); return r;
}
/** The fields of a resume token, MongoDB's or ours, that come before the event itself. */
function resumeToken(t) {
    const d = t?._data; if (typeof d != "string" || !/^82([0-9A-F]{2})+$/i.test(d)) throw fail("FailedToParse", "resume token string was not a valid hex string");
    const b = Buffer.from(d, "hex"), o = {clusterTime: new B.Timestamp(b.readUInt32BE(1), b.readUInt32BE(5))}; let p = 9;
    const int = () => { const c = b[p++]; if (c == 0x29) return 0; const n = c - 0x2a; let v = 0; for (let i = 0; i < n; i++) v = v * 256 + b[p++]; return Math.floor(v / 2); };
    o.version = int(); o.tokenData = 0; let n = null;
    if (b[p] == 0x2c && b[p + 1] <= 2 && b[p + 2] !== 0 || b[p] == 0x2c && b[p + 1] == 1 && b.length < 24 || b[p] == 0x2c && b[p + 1] == 2) { p += b[p + 1] == 2 ? 6 : 2; o.tokenType = 128; n = b.readUInt32BE(p); p += 4; } else o.tokenType = int();
    o.tokenData = o.tokenType; o.txnOpIndex = new B.NumberLong(n ?? (b[p] == 4 ? 0 : int())); o.fromInvalidate = b[p++] == 0x6f;
    if (b[p] == 0x5a) { const len = b[p + 1]; o.uuid = B.HexData(b[p + 2], b.toString("hex", p + 3, p + 3 + len)); } return o;
}

Object.assign(G, B.default ?? {}, {NumberLong: B.NumberLong, NumberInt: B.NumberInt, NumberDecimal: B.NumberDecimal, ObjectId: B.ObjectId, Timestamp: B.Timestamp, BinData: B.BinData, HexData: B.HexData, MD5: B.MD5, UUID: B.UUID, Code: B.Code, DBPointer: B.DBPointer, DBRef: B.DBRef, MinKey: B.MinKey, MaxKey: B.MaxKey, BSON: Object});
Object.assign(G, {
    print: (...a) => say(a.map((x) => typeof x == "string" ? x : String(x)).join(" ")), sleep: (ms) => { if (typeof ms != "number" && !(ms instanceof B.NumberLong)) throw fail(16259, "sleep takes a single numeric argument"); sleep(Number(ms)); }, gc() {}, version: () => VERSION, getJSHeapLimitMB: () => 1100,
    buildInfo: () => G.getBuildInfo(), getBuildInfo: () => ({version: VERSION, gitVersion: "", modules: [], allocator: "tcmalloc-google", javascriptEngine: "mozjs", sysInfo: "deprecated", versionArray: VERSION.split(".").map(Number).concat(0), bits: 64, debug: false, maxBsonObjectSize: 16777216, buildEnvironment: {target_arch: "x86_64", target_os: "linux", distarch: "x86_64"}, storageEngines: ["wiredTiger"], ok: 1}),
    interpreterVersion: () => "V8", isInteractive: () => false, getMemInfo: () => ({virtual: 100, resident: 100}), _isWindows: () => false, _isAddressSanitizerActive: () => false,
    bsonWoCompare: compare("bsonWoCompare", {names: true}), bsonUnorderedFieldsCompare: compare("bsonUnorderedFieldsCompare", {names: true, unordered: true}), bsonBinaryEqual: (a, b) => { const [x, y] = both(a, b); return x.equals(y); },
    bsonObjToArray: (o) => Object.values(o), bsonToBase64: (o) => Buffer.from(B.encode(o)).toString("base64"), bsonGetImmutable: (o) => o, tostrictjson: (x) => { if (typeof x != "object" || !x) throw fail("BadValue", "tostrictjson takes a BSON object"); return strict(x); },
    dumpBSONAsHex: (o) => Buffer.from(B.encode(o)).toString("hex").toUpperCase(), hexToBSON: (h) => B.decode(Buffer.from(h, "hex")),
    _buildBsonObj: (...a) => B.fromPairs(a), _resultSetsEqualUnordered: (a, b) => sameSets(a, b, {names: true, unordered: true}), _resultSetsEqualUnorderedWithUnorderedArrays: (a, b) => sameSets(a, b, {names: true, unordered: true, lists: true}), _resultSetsEqualNormalized: (a, b) => sameSets(a.map(rough), b.map(rough), {names: true, unordered: true, lists: true}),
    _compareStringsWithCollation(a, b, c) { if (c.locale == "simple") return Buffer.compare(Buffer.from(a), Buffer.from(b)); return Math.sign(new Intl.Collator(c.locale.replace("_", "-").split("@")[0], {sensitivity: {1: "base", 2: "accent"}[c.strength] ?? "variant", numeric: !!c.numericOrdering, ignorePunctuation: c.alternate == "shifted", caseFirst: c.caseFirst == "upper" || c.caseFirst == "lower" ? c.caseFirst : "false"}).compare(a, b)); },
    numberDecimalsEqual: (a, b) => { if (!(a instanceof B.NumberDecimal) || !(b instanceof B.NumberDecimal)) throw fail("BadValue", "Both the arguments of numberDecimalsEqual must be of type 'NumberDecimal'"); return B.decimals.equal(a, b); },
    numberDecimalsAlmostEqual: (a, b, p) => { if (!(a instanceof B.NumberDecimal) || !(b instanceof B.NumberDecimal)) throw fail("BadValue", "Both the arguments of numberDecimalsAlmostEqual must be of type 'NumberDecimal'"); return B.decimals.near(a, b, p); }, _decimal128Limit: B.decimals.limit,
    convertShardKeyToHashed: B.hashValue, computeSHA256Block: (m) => new B.BinData(0, crypto.createHash("sha256").update(bytes(m)).digest("base64")), computeSHA256Hmac: (k, m) => new B.BinData(0, crypto.createHmac("sha256", bytes(k)).update(bytes(m)).digest("base64")),
    hex_md5: (s) => crypto.createHash("md5").update(String(s)).digest("hex"), _fnvHashToHexString: (s) => { let h = 0xcbf29ce484222325n; for (const c of Buffer.from(s)) h = BigInt.asUintN(64, (h ^ BigInt(c)) * 0x100000001b3n); return h.toString(16); },
    _srand: (n) => { seed = BigInt.asUintN(64, BigInt(Math.trunc(Number(n)) || 0) * 0x9e3779b97f4a7c15n + 0x2545f4914f6cdd1dn) || 1n; }, _rand: () => { seed ^= seed << 13n & 0xffffffffffffffffn; seed ^= seed >> 7n; seed ^= seed << 17n & 0xffffffffffffffffn; return Number(seed >> 11n) / 2 ** 53; },
    _getEnv: (k) => env[k] ?? "", _replMonitorStats: () => ({}), _forgetReplSet() {}, _setShellFailPoint: () => ({ok: 1}), _createSecurityToken: () => { throw fail(1, "no tenants here"); }, _createTenantToken: () => { throw fail(1, "no tenants here"); },
    getFCVConstants: () => { const [a] = VERSION.split("."); return {latest: `${a}.0`, lastContinuous: "8.3", lastLTS: "8.0", numSinceLastLTSRelease: 4}; }, decodeResumeToken: resumeToken, eventResumeTokenType: 128, highWaterMarkResumeTokenType: 0, internalModule: () => ({now: () => performance.now(), performance}),
    fileExists: (f) => fs.existsSync(file(f)), pathExists: (f) => fs.existsSync(file(f)), listFiles: (d) => fs.readdirSync(file(d), {withFileTypes: true}).map((e) => { const name = path.join(String(d), e.name), size = e.isDirectory() ? undefined : fs.statSync(name).size; return {name, baseName: e.name, isDirectory: e.isDirectory(), ...(size === undefined ? {} : {size})}; }),
    ls: (d = ".") => fs.readdirSync(file(d), {withFileTypes: true}).map((e) => path.join(String(d), e.name) + (e.isDirectory() ? "/" : "")), pwd: () => process.cwd(), cd: (d) => { process.chdir(d); }, cat: (f, binary) => fs.readFileSync(file(f), binary ? "latin1" : "utf8"), mkdir: (d) => { const had = fs.existsSync(file(d)); fs.mkdirSync(file(d), {recursive: true}); return {exists: true, created: !had}; },
    removeFile: (f) => { const had = fs.existsSync(file(f)); fs.rmSync(file(f), {recursive: true, force: true}); return had; }, copyFile: (a, b) => { fs.copyFileSync(file(a), file(b)); }, copyDir: (a, b) => { fs.cpSync(file(a), file(b), {recursive: true}); }, copyDbpath: (a, b) => { fs.rmSync(file(b), {recursive: true, force: true}); fs.cpSync(file(a), file(b), {recursive: true}); },
    resetDbpath: (d) => { fs.rmSync(file(d), {recursive: true, force: true}); fs.mkdirSync(file(d), {recursive: true}); }, writeFile: (f, s, binary) => { fs.writeFileSync(file(f), s, binary ? "latin1" : "utf8"); }, appendFile: (f, s) => { fs.appendFileSync(file(f), s); }, md5sumFile: (f) => crypto.createHash("md5").update(fs.readFileSync(file(f))).digest("hex"), umask: (m) => process.umask(m), getFileMode: (f) => fs.statSync(file(f)).mode & 0o777,
    writeBsonArrayToFile: (f, l) => { fs.writeFileSync(file(f), Buffer.concat(l.map((d) => Buffer.from(B.encode(d))))); }, _readDumpFile: (f) => { const b = fs.readFileSync(file(f)), out = []; for (let at = 0; at < b.length; at += b.readInt32LE(at)) out.push(B.decode(b, at)); return out; }, getStringWidth: (s) => s.length, hostname: () => os.hostname(), getHostName: () => os.hostname(),
    _startMongoProgram: (...a) => pid(start(false, undefined, a)), runProgram: (...a) => wait(start(false, "sh", a)), run: (...a) => wait(start(false, "sh", a)), _runMongoProgram: (...a) => wait(start(false, "sh", a)), runNonMongoProgram: (...a) => wait(start(false, "sh", a)), runNonMongoProgramQuietly: (...a) => wait(start(true, "sh", a)),
    _stopMongoProgram: (port, signal, o, waitpid = true) => { const p = ports.get(Number(port)); if (!p) { say(`No db started on port: ${port}`); return 0; } if (!waitpid) { ask({op: "kill", pid: p, signal: Number(signal) || 15}); return 0; } ports.delete(Number(port)); return stop(p, signal); }, stopMongoProgramByPid: (p, signal) => stop(p, signal),
    waitProgram: wait, waitMongoProgram: (port) => wait(ports.get(Number(port))), checkProgram: (p) => { const r = ask({op: "check", pid: Number(p)}); return r.alive ? {alive: true} : {alive: false, exitCode: r.code}; }, _runningMongoChildProcessIds: () => ask({op: "running"}).pids.map(pid), rawMongoProgramOutput: (re) => { const t = ask({op: "output"}).text; if (re === undefined) return t; const r = re instanceof RegExp ? re : new RegExp(re); return t.split("\n").filter((l) => r.test(l)).map((l) => l + "\n").join(""); }, clearRawMongoProgramOutput: () => { ask({op: "clear"}); },
    benchRun: bench, benchRunSync: bench, benchRunOnce: bench, benchStart: (a) => ({a}), benchFinish: (h) => bench({...h.a, seconds: 1}), _threadInject: (p) => { Object.assign(p, Threads); }, _scopedThreadInject: (p) => { Object.assign(p, Threads); }, CountDownLatch: Latches,
    _shouldRetryWrites: () => retry, _shouldUseImplicitSessions: () => sessions, _apiParameters: () => ({}), ErrorCodes: {}, quit: (n = 0) => end(Number(n)), load: (f) => { const p = locate(String(f)); new vm.Script(fs.readFileSync(p, "utf8"), {filename: p, importModuleDynamically: dynamic}).runInThisContext(); return true; },
});
G.__mrerror__ = undefined; B.hooks.compile = (code) => new vm.Script(code, {filename: "(function)", importModuleDynamically: dynamic}).runInThisContext();
G.bsonsize = Object.bsonsize = (o) => { if (o === null || o === undefined) return 0; if (typeof o != "object") throw fail("BadValue", "argument to bsonsize has to be an object"); return B.encode(o).length; };
RegExp.prototype.toJSON = function () { return {$regex: this.source, $options: this.flags}; };
let retry = true, sessions = true, dbPath = "/tmp/data/db";
function end(code) { for (const p of ask({op: "running"}).pids) try { process.kill(p, 9); } catch { /* gone */ } if (isMainThread) process.exit(code); else throw fail(1, `quit(${code}) in a thread`); }

// ---- Modules: names are paths from the top of MongoDB's source
const modules = new Map(), locate = (s, from) => { s = s.replace(/^std:(.*)$/, "src/mongo/shell/std/$1.js"); const p = s.startsWith(".") && from ? path.resolve(path.dirname(from), s) : path.resolve(SOURCE, s); return fs.existsSync(p) ? p : fs.existsSync(p + ".js") ? p + ".js" : path.resolve(s); };
const dynamic = async (s, ref) => { const p = locate(s, ref?.identifier ?? ref?.filename), m = module(p); if (m.status == "unlinked") await m.link(link); if (m.status != "evaluated") await m.evaluate(); return m; };
function module(p) {
    let m = modules.get(p); if (m) return m; if (!fs.existsSync(p)) throw new Error(`Failed to open: ${p}`);
    m = new vm.SourceTextModule(fs.readFileSync(p, "utf8"), {identifier: p, importModuleDynamically: dynamic, initializeImportMeta: (meta) => { meta.url = p; }}); modules.set(p, m); return m;
}
const link = (s, from) => module(locate(s, from.identifier));
/** As MongoDB's shell does it: a file is a script, unless it only parses as a module. */
async function execute(code, name) {
    let script; try { script = new vm.Script(code, {filename: name, importModuleDynamically: dynamic}); } catch (e) { if (!(e instanceof SyntaxError)) throw e; }
    if (script) return script.runInThisContext();
    const m = new vm.SourceTextModule(code, {identifier: name, importModuleDynamically: dynamic}); await m.link(link); await m.evaluate();
}
function errorCodes() {
    const text = fs.readFileSync(`${SOURCE}/src/mongo/base/error_codes.yml`, "utf8").replace(/^\s*#.*$/gm, ""), groups = {}, names = {}, cats = [...text.slice(text.indexOf("error_categories:"), text.indexOf("error_codes:")).matchAll(/^\s*- (\w+)/gm)].map((m) => m[1]);
    for (const c of cats) groups[c] = new Set();
    for (const m of text.slice(text.indexOf("error_codes:")).matchAll(/\{([^{}]*)\}/g)) {
        const code = /code:\s*(\d+)/.exec(m[1]), name = /name:\s*(\w+)/.exec(m[1]), of = /categories:\s*\[([^\]]*)\]/.exec(m[1]); if (!code || !name) continue;
        codes[name[1]] = +code[1]; names[code[1]] = name[1]; for (const c of of?.[1].split(",") ?? []) groups[c.trim()]?.add(name[1]);
    }
    const guard = {get(o, k) { if (typeof k != "symbol" && !(k in o) && !(k in Object)) throw new Error(`Unknown Error Code: ${String(k)}`); return o[k]; }}, all = {...codes};
    for (const [c, set] of Object.entries(groups)) { all[c] = set; all[`is${c}`] = (e) => set.has(typeof e == "number" ? names[e] : e); }
    all.doMongosRewrite = (_, e) => e; all.probeMongosRewrite = () => false; G.ErrorCodes = new Proxy(all, guard); G.ErrorCodeStrings = new Proxy(names, guard);
}
async function boot() {
    errorCodes(); const dir = "src/mongo/shell/", run = async (f) => { const p = path.join(SOURCE, f); await execute(fs.readFileSync(p, "utf8"), p); };
    // what must exist before the first file of the shell runs
    for (const k of ["process", "Buffer", "global", "require", "navigator", "fetch", "setTimeout", "setInterval", "setImmediate"]) delete G[k];
    G.TestData ??= undefined; await run("src/mongo/scripting/mozjs/common/jsfiles/types.js");
    const order = env.SHELL_ORDER?.split(",") ?? ["assert_global", "utils_global", "utils_auth_global", "utils_sh_global", "db_global", "mongo", "query_global", "collection", "crud_api", "explain_query_global", "explainable_global", "bulk_api_global", "session_global", "multi_router_global", "check_log_global", "bridge_global", "data_consistency_checker_global", "feature_compatibility_version_global", "servers_global", "servers_misc_global"];
    for (const f of order) await dynamic(`${dir}${f}.js`, null);
    if (G.MongoRunner) { G.MongoRunner.dataDir = env.MONGO_DATA ?? dbPath; G.MongoRunner.dataPath = `${G.MongoRunner.dataDir}/`; }
}
async function main(argv) {
    const o = {files: [], evals: []}; const known = {"--host": "host", "--port": "port", "-u": "user", "--username": "user", "-p": "pwd", "--password": "pwd", "--authenticationDatabase": "db", "--authenticationMechanism": "mechanism", "--setShellParameter": "x", "--testData": "test", "--networkMessageCompressors": "x"};
    for (let i = 0; i < argv.length; i++) {
        let a = argv[i], v; if (/^--\w+=/.test(a)) { v = a.slice(a.indexOf("=") + 1); a = a.slice(0, a.indexOf("=")); }
        if (a == "--eval") o.evals.push(v ?? argv[++i]); else if (known[a]) o[known[a]] = v ?? argv[++i]; else if (a == "--nodb") o.nodb = true; else if (a == "--retryWrites") retry = true; else if (a == "--disableImplicitSessions") sessions = false; else if (a.startsWith("-")) { /* no matter */ } else if (/\.js$/.test(a)) o.files.push(a); else o.url = a;
    }
    retry = argv.includes("--retryWrites"); if (o.test) G.TestData = JSON.parse(o.test); await boot();
    let code = 0;
    try {
        if (!o.nodb) {
            let u = o.url ?? ""; if (!u.startsWith("mongodb://")) { const h = o.host ?? "127.0.0.1", [set, list] = h.includes("/") && !h.startsWith("/") ? h.split("/") : ["", h], hosts = list.split(",").map((x) => o.port && !/:\d+$/.test(x) ? `${x}:${o.port}` : x); u = `mongodb://${hosts.join(",")}/${u}${set ? `?replicaSet=${set}` : ""}`; }
            G.db = G.connect(u); if (o.user) { const p = {user: o.user, pwd: o.pwd, db: o.db ?? G.db.getName()}; if (o.mechanism) p.mechanism = o.mechanism; G.db.getMongo().auth(p); }
        }
        await execute(fs.readFileSync(`${SOURCE}/src/mongo/shell/prelude.js`, "utf8"), "prelude.js");
        for (const e of o.evals) await execute(e, "(shell eval)");
        for (const f of o.files) await execute(fs.readFileSync(locate(f), "utf8"), locate(f));
    } catch (e) { say(`uncaught exception: ${e?.stack ?? e}${e?.code !== undefined && typeof e.code != "string" ? ` [code ${e.code}]` : ""}`); if (e?.extraInfo) say(JSON.stringify(e.extraInfo)); code = 253; }
    end(code);
}
async function thread({body, port, out}) {
    let r; try { await boot(); const {fn, args} = B.decode(Buffer.from(body)); let v = fn.apply(undefined, args); if (v instanceof Promise) v = await v; r = {value: v}; } catch (e) { r = {error: String(e?.stack ?? e), ...(typeof e?.code == "number" ? {code: e.code} : {})}; }
    port.postMessage(Uint8Array.from(B.encode(r))); Atomics.store(out, 0, 1); Atomics.notify(out, 0); io.terminate();
}
if (!SOURCE) { say("set MONGO_SOURCE to MongoDB's source code"); process.exit(1); }
if (isMainThread) await main(process.argv.slice(2)); else await thread(workerData.thread);
