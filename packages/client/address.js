// What an address such as mongodb://ada:secret@db1,db2/shop?replicaSet=rs says, together with the options in the program.
"use strict";
const { readFileSync } = require("node:fs");

const yes = (v, name) => {
  if (v === true || v === "true") return true;
  if (v === false || v === "false") return false;
  throw new TypeError(`${name} is true or false`);
};
const number = (v, name) => {
  const n = v === "" || typeof v === "boolean" ? NaN : Number(v);
  if (!Number.isInteger(n) || n < 0) throw new TypeError(`${name} is a whole number`);
  return n;
};
const text = (v, name) => {
  if (typeof v !== "string" || !v) throw new TypeError(`${name} is a text`);
  return v;
};
const some = (v, name) => {
  if (!number(v, name)) throw new TypeError(`${name} is at least 1`);
  return Number(v);
};
// what both an address and the program can say
const BOTH = {
  replicaSet: text, authSource: text, authMechanism: text, appName: text, readPreference: text,
  tls: yes, tlsCAFile: text, tlsCertificateKeyFile: text, tlsCertificateKeyFilePassword: text, tlsAllowInvalidCertificates: yes, tlsAllowInvalidHostnames: yes, tlsInsecure: yes,
  connectTimeoutMS: number, socketTimeoutMS: number, serverSelectionTimeoutMS: number, waitQueueTimeoutMS: number, heartbeatFrequencyMS: some,
  maxPoolSize: some, sharedConnections: some, retryReads: yes, retryWrites: yes, directConnection: yes,
  w: (v) => (/^\d+$/.test(v) ? Number(v) : v), journal: yes, wtimeoutMS: number,
};
// changes nothing that a program could notice, so an address that has it still works
const NOTHING = ["minPoolSize", "maxIdleTimeMS", "maxConnecting", "compressors", "zlibCompressionLevel", "localThresholdMS", "useNewUrlParser", "useUnifiedTopology", "monitorCommands", "driverInfo", "serverMonitoringMode"];
// how Node.js itself takes what an encrypted connection needs
const NODE = ["ca", "cert", "key", "passphrase", "rejectUnauthorized", "checkServerIdentity", "secureContext", "servername", "ciphers", "minVersion", "maxVersion"];
// what the program says in its own forms
const PROGRAM = ["auth", ...NODE, "writeConcern", "j", "ignoreUndefined", "serializeFunctions", "checkKeys", "promoteLongs", "promoteValues", "promoteBuffers", "useBigInt64", "bsonRegExp", "raw"];
const names = new Map([...Object.keys(BOTH), ...NOTHING].map((n) => [n.toLowerCase(), n]));
names.set("ssl", "tls");

const DEFAULTS = { connectTimeoutMS: 30_000, socketTimeoutMS: 0, serverSelectionTimeoutMS: 30_000, waitQueueTimeoutMS: 0, heartbeatFrequencyMS: 10_000, maxPoolSize: 100, sharedConnections: 2, retryReads: true, retryWrites: true, directConnection: false };

const plain = (s, what) => {
  try {
    return decodeURIComponent(s);
  } catch {
    throw new TypeError(`the ${what} in the address has a % that means nothing: write it as %25`);
  }
};
const place = (h) => {
  const m = /^(\[[0-9a-fA-F:.%]+\]|[^:[\]]+)(?::(\d+))?$/.exec(h);
  const port = Number(m?.[2] ?? 27017);
  if (!m || port < 1 || port > 65535) throw new TypeError(`'${h}' in the address is not a host with a port`);
  return `${m[1].toLowerCase()}:${port}`;
};
/** "[::1]:27017" as what a socket takes. */
const split = (place) => {
  const at = place.lastIndexOf(":");
  return { host: place.slice(0, at).replace(/^\[(.*)\]$/, "$1"), port: Number(place.slice(at + 1)) };
};

/** Throws a TypeError for what it does not understand: an option that is passed over in silence is found out too late. */
const read = (address, options = {}) => {
  if (typeof address !== "string") throw new TypeError("the first argument is the address of a server, as mongodb://localhost:27017");
  if (address.startsWith("mongodb+srv:")) throw new TypeError("mongodb+srv:// isn't supported: name the servers, as mongodb://db1,db2/?replicaSet=rs");
  // the last @ before the path: some write one in the password as it is
  const m = /^mongodb:\/\/(?:([^/?]*)@)?([^/?@]+)(?:\/([^?]*))?(?:\?(.*))?$/s.exec(address);
  if (!m) throw new TypeError("the address looks like mongodb://localhost:27017. A directory is opened by the package in packages/node, and https:// by the one in packages/http");
  const [, who, hosts, db, query] = m;
  // a password with a / or ? ends where the servers would begin: say so, and not what it is
  const rest = `${db ?? ""}?${query ?? ""}`;
  let all;
  try {
    all = hosts.split(",").map(place);
  } catch (e) {
    if (!rest.includes("@")) throw e;
  }
  const unescaped = () => new TypeError("the address has an @ after a / or ?. In a user name and a password, / is written as %2F, ? as %3F and @ as %40");
  if (!all || db?.includes("@") || rest.split("=")[0].includes("@")) throw unescaped();
  const s = { ...DEFAULTS, hosts: [...new Set(all)], db: db ? plain(db, "database") : undefined };
  if (who !== undefined) {
    const at = who.indexOf(":");
    s.user = plain(at < 0 ? who : who.slice(0, at), "user name");
    if (at >= 0) s.password = plain(who.slice(at + 1), "password");
  }
  const take = (name, v) => { if (BOTH[name]) s[name] = BOTH[name](v, name); };
  for (const part of (query ?? "").split("&").filter(Boolean)) {
    const at = part.indexOf("=");
    const name = names.get(plain(part.slice(0, at < 0 ? undefined : at), "option").toLowerCase());
    if (!name && query.includes("@")) throw unescaped(); // (it may be a part of the password)
    if (!name) throw new TypeError(`the address has an option that this package doesn't know: ${part.slice(0, at < 0 ? undefined : at)}`);
    take(name, at < 0 ? "" : plain(part.slice(at + 1), "option"));
  }
  for (const [given, v] of Object.entries(options)) {
    if (v === undefined || PROGRAM.includes(given)) continue;
    const name = given === "ssl" ? "tls" : given;
    if (!BOTH[name] && !NOTHING.includes(name)) throw new TypeError(`this package doesn't know the option ${given}`);
    take(name, v);
  }
  if (options.auth) {
    s.user = options.auth.username;
    s.password = options.auth.password;
  }
  if (s.user !== undefined && (!s.user || typeof s.password !== "string")) throw new TypeError("to sign in takes a user name and a password");
  if (s.authMechanism && !["DEFAULT", "SCRAM-SHA-1", "SCRAM-SHA-256"].includes(s.authMechanism)) throw new TypeError(`authMechanism is SCRAM-SHA-256 or SCRAM-SHA-1, not ${s.authMechanism}`);
  if (s.authMechanism === "DEFAULT") delete s.authMechanism;
  if (s.readPreference && !["primary", "primaryPreferred"].includes(s.readPreference)) throw new TypeError("this package reads from the primary only, so readPreference can't be another");
  s.authSource ??= s.db ?? "admin";
  if (s.directConnection && s.hosts.length > 1) throw new TypeError("directConnection is for an address with one server");

  const { w, journal: j, wtimeoutMS: wtimeout } = s;
  if (w !== undefined || j !== undefined || wtimeout !== undefined) s.writeConcern = { ...(w === undefined ? {} : { w }), ...(j === undefined ? {} : { j }), ...(wtimeout === undefined ? {} : { wtimeout }) };

  const secret = NODE.filter((n) => options[n] !== undefined);
  const asks = secret.length > 0 || Object.keys(s).some((n) => n.startsWith("tls") && n !== "tls");
  if (s.tls === false && asks) throw new TypeError("there are options for an encrypted connection, but tls is false");
  if (s.tls || asks) {
    const own = s.tlsCertificateKeyFile && readFileSync(s.tlsCertificateKeyFile);
    s.secure = { ...(own ? { cert: own, key: own } : {}), ...Object.fromEntries(secret.map((n) => [n, options[n]])) };
    if (s.tlsCAFile) s.secure.ca = readFileSync(s.tlsCAFile);
    if (s.tlsCertificateKeyFilePassword) s.secure.passphrase = s.tlsCertificateKeyFilePassword;
    if (s.tlsInsecure || s.tlsAllowInvalidCertificates) s.secure.rejectUnauthorized = false;
    if (s.tlsInsecure || s.tlsAllowInvalidHostnames) s.secure.checkServerIdentity = () => undefined;
  }
  return s;
};
module.exports = { read, place, split };
