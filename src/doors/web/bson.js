"use strict";
// Values between the server and the page: BSON as bytes, and as text the way the shell writes it. Both ways keep every type:
// 5 is an int, 5.0 a double and Long("5") a long. What has no form of its own is shown as Raw(type, "base64").
class Id { constructor(hex) { this.hex = hex } }
class Double { constructor(v) { this.v = v } valueOf() { return this.v } }
class Decimal { constructor(text) { this.text = text } }
class Raw { constructor(type, bytes) { this.type = type; this.bytes = bytes } }

const hex = b => Array.from(b, x => x.toString(16).padStart(2, "0")).join("");
const unhex = s => Uint8Array.from(s.match(/../g) || [], x => parseInt(x, 16));
const base64 = b => { let s = ""; for (const x of b) s += String.fromCharCode(x); return btoa(s) };
const unbase64 = s => Uint8Array.from(atob(s), c => c.charCodeAt(0));
const utf8 = new TextEncoder(), text8 = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
/** A double that looks like an int needs a mark of its own. */
const double = v => Number.isInteger(v) && !Object.is(v, -0) ? new Double(v) : v;

// ---- from bytes ----

/** Reads a document. Documents under a name in `asMaps` become Maps, which keep the order of all fields and
 *  tell 5.0 from 5; others are plain objects with plain numbers. */
function decode(bytes, asMaps = []) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let at = 0;
  // (a name that is no UTF-8 can be shown, but not written back as it was: like a name that is there twice, it makes the document one to look at)
  let odd = false;
  const cstring = () => { const from = at; while (bytes[at]) at++; const b = bytes.subarray(from, at++); try { return text8.decode(b) } catch { odd = true; return new TextDecoder("utf-8", { ignoreBOM: true }).decode(b) } };
  const doc = (kind, maps) => {
    const end = at + view.getInt32(at, true) - 1, out = kind === 4 ? [] : maps ? new Map() : {};
    at += 4;
    while (at < end) {
      const t = bytes[at++], key = cstring(), strange = odd, v = (odd = false, value(t, maps || asMaps.includes(key)));
      if ((maps || kind === 4) && (strange || (v instanceof Map || Array.isArray(v)) && v.twice)) out.twice = true;
      if (kind === 4) out.push(v);
      else if (maps) { if (out.has(key)) out.twice = true; out.set(key, v) }
      else Object.defineProperty(out, key, { value: v, enumerable: true, writable: true, configurable: true });
    }
    at = end + 1;
    return out;
  };
  const take = n => bytes.slice(at, at += n);
  const value = (t, maps) => {
    const from = at;
    switch (t) {
      case 1: { at += 8; const v = view.getFloat64(from, true); return maps ? double(v) : v }
      case 2: { const n = view.getInt32(at, true); at += 4 + n; try { return text8.decode(bytes.subarray(from + 4, at - 1)) } catch { return new Raw(t, bytes.slice(from, at)) } }
      case 3: case 4: return doc(t, maps);
      case 7: return new Id(hex(take(12)));
      case 8: return !!bytes[at++];
      case 9: { at += 8; const ms = Number(view.getBigInt64(from, true)); return Math.abs(ms) <= 8.64e15 ? new Date(ms) : new Raw(t, bytes.slice(from, at)) }
      case 10: return null;
      case 16: at += 4; return view.getInt32(from, true);
      case 18: at += 8; return view.getBigInt64(from, true);
      case 19: return new Decimal(decimalText(take(16)));
      case 5: return new Raw(t, take(5 + view.getInt32(at, true)));
      case 11: while (bytes[at++]); while (bytes[at++]); return new Raw(t, bytes.slice(from, at));
      case 12: return new Raw(t, take(16 + view.getInt32(at, true)));
      case 13: case 14: return new Raw(t, take(4 + view.getInt32(at, true)));
      case 15: return new Raw(t, take(view.getInt32(at, true)));
      case 17: return new Raw(t, take(8));
      case 6: case 127: case 255: return new Raw(t, new Uint8Array());
    }
    throw Error(`The server sent a value of type ${t}, which this page doesn't know.`);
  };
  return doc(3, false);
}

// ---- to bytes ----

function encode(doc) {
  let buf = new Uint8Array(1024), view = new DataView(buf.buffer), n = 0;
  const room = k => { if (n + k > buf.length) { const b = new Uint8Array(Math.max(buf.length * 2, n + k)); b.set(buf); buf = b; view = new DataView(b.buffer) } };
  const byte = b => { room(1); buf[n++] = b }, put = b => { room(b.length); buf.set(b, n); n += b.length }, int = v => { room(4); view.setInt32(n, v, true); n += 4 };
  const element = (key, v) => {
    if (v === undefined) return;
    const k = utf8.encode(key);
    if (k.includes(0)) throw Error("A field name can't have a zero character in it.");
    const [t, write] = kind(v);
    byte(t); put(k); byte(0); write();
  };
  const list = all => { const start = n; int(0); for (const [k, v] of all) element(k, v); byte(0); view.setInt32(start, n - start, true) };
  const kind = v => {
    if (v === null) return [10, () => {}];
    switch (typeof v) {
      case "string": return [2, () => { const s = utf8.encode(v); int(s.length + 1); put(s); byte(0) }];
      case "boolean": return [8, () => byte(+v)];
      case "bigint": return [18, () => { room(8); view.setBigInt64(n, v, true); n += 8 }];
      case "number": return v === (v | 0) && !Object.is(v, -0) ? [16, () => int(v)] : [1, () => { room(8); view.setFloat64(n, v, true); n += 8 }];
    }
    if (v instanceof Double) return [1, () => { room(8); view.setFloat64(n, v.v, true); n += 8 }];
    if (v instanceof Id) return [7, () => put(unhex(v.hex))];
    if (v instanceof Date) return [9, () => { room(8); view.setBigInt64(n, BigInt(v.getTime()), true); n += 8 }];
    if (v instanceof Decimal) return [19, () => put(decimalBytes(v.text))];
    if (v instanceof Raw) return [v.type, () => put(v.bytes)];
    if (Array.isArray(v)) return [4, () => list(v.entries().map(([i, x]) => ["" + i, x === undefined ? null : x]))];
    return [3, () => list(v instanceof Map ? v : Object.entries(v))];
  };
  list(doc instanceof Map ? doc : Object.entries(doc));
  return buf.slice(0, n);
}

// ---- decimals of 128 bits ----

function decimalText(b) {
  const v = new DataView(b.buffer), low = v.getBigUint64(0, true), high = v.getBigUint64(8, true);
  const sign = high >> 63n ? "-" : "", top = high >> 58n & 31n;
  if (top === 31n) return "NaN";
  if (top === 30n) return sign + "Infinity";
  const large = (high >> 61n & 3n) === 3n; // more digits than allowed, which counts as zero
  const exp = Number(high >> (large ? 47n : 49n) & 0x3fffn) - 6176;
  let digits = large ? 0n : (high & 0x1ffffffffffffn) << 64n | low;
  if (digits >= 10n ** 34n) digits = 0n;
  const s = digits.toString(), point = exp + s.length;
  if (exp > 0 || point < -5) return `${sign}${s[0]}${s.length > 1 ? "." + s.slice(1) : ""}E${point > 0 ? "+" : ""}${point - 1}`;
  return sign + (exp === 0 ? s : point > 0 ? `${s.slice(0, point)}.${s.slice(point)}` : `0.${"0".repeat(-point)}${s}`);
}
function decimalBytes(text) {
  const out = new Uint8Array(16), v = new DataView(out.buffer), put = (hi, lo) => { v.setBigUint64(0, lo, true); v.setBigUint64(8, hi, true); return out };
  const m = /^([+-]?)(?:(\d*)(?:\.(\d*))?(?:e([+-]?\d+))?|(inf(?:inity)?)|(nan))$/i.exec(text.trim());
  if (!m || !m[5] && !m[6] && !(m[2] || m[3])) throw Error(`${text} is no decimal number.`);
  const sign = m[1] === "-" ? 1n << 63n : 0n;
  if (m[6]) return put(31n << 58n, 0n);
  if (m[5]) return put(sign | 30n << 58n, 0n);
  let digits = BigInt((m[2] || "") + (m[3] || "")), exp = Number(m[4] || 0) - (m[3] || "").length;
  while (exp > 6111 && digits < 10n ** 33n) { digits *= 10n; exp-- }
  if (digits >= 10n ** 34n || exp > 6111 || exp < -6176) throw Error(`${text} has more digits than a decimal can hold.`);
  return put(sign | BigInt(exp + 6176) << 49n | digits >> 64n, digits & 0xffffffffffffffffn);
}

// ---- to text ----

const plainName = /^[A-Za-z_$][\w$]*$/;
/** `lines`: every field on its own line. */
function show(v, lines = false, indent = "") {
  if (v === null || typeof v === "string" || typeof v === "boolean") return JSON.stringify(v);
  if (typeof v === "bigint") return `Long("${v}")`;
  if (typeof v === "number") return Object.is(v, -0) ? "-0.0" : String(v);
  if (v instanceof Double) return /[.e]/.test(v.v) ? String(v.v) : v.v + ".0";
  if (v instanceof Id) return `ObjectId("${v.hex}")`;
  if (v instanceof Date) return `ISODate("${v.toISOString()}")`;
  if (v instanceof Decimal) return `Decimal128("${v.text}")`;
  if (v instanceof Raw) return showRaw(v);
  const array = Array.isArray(v), inner = indent + "  ";
  const all = array ? v.map(x => show(x, lines, inner)) : [...v instanceof Map ? v : Object.entries(v)].map(([k, x]) => `${plainName.test(k) ? k : JSON.stringify(k)}: ${show(x, lines, inner)}`);
  const [open, close] = array ? "[]" : "{}";
  if (!all.length) return open + close;
  if (lines) return `${open}\n${all.map(a => inner + a).join(",\n")}\n${indent}${close}`;
  return array ? `[${all.join(", ")}]` : `{ ${all.join(", ")} }`;
}
function showRaw({ type, bytes }) {
  const view = new DataView(bytes.buffer, bytes.byteOffset);
  if (type === 5 && bytes[4] === 4 && bytes.length === 21) return `UUID("${hex(bytes.subarray(5)).replace(/(.{8})(.{4})(.{4})(.{4})/, "$1-$2-$3-$4-")}")`;
  if (type === 5) return `BinData(${bytes[4]}, "${base64(bytes.subarray(5))}")`;
  if (type === 17) return `Timestamp(${view.getUint32(4, true)}, ${view.getUint32(0, true)})`;
  if (type === 255) return "MinKey()";
  if (type === 127) return "MaxKey()";
  if (type === 11) try {
    const [pattern, flags] = text8.decode(bytes).split("\0");
    return `RegExp(${JSON.stringify(pattern)}, ${JSON.stringify(flags)})`;
  } catch { /* shown as bytes */ }
  return `Raw(${type}, "${base64(bytes)}")`;
}

// ---- from text ----

const joined = (...parts) => { const o = new Uint8Array(parts.reduce((n, p) => n + p.length, 0)); let n = 0; for (const p of parts) { o.set(p, n); n += p.length } return o };
const words32 = (...n) => { const o = new Uint8Array(4 * n.length), v = new DataView(o.buffer); n.forEach((x, i) => v.setUint32(4 * i, x, true)); return o };
const regex = (pattern, flags = "") => {
  if ((pattern + flags).includes("\0")) throw Error("A regular expression can't have a zero character in it");
  return new Raw(11, utf8.encode(`${pattern}\0${[...flags].sort().join("")}\0`));
};
/** Nothing at all is no number, though JavaScript takes it for 0. */
const given = v => { if (v === undefined || v === null || typeof v === "string" && !v.trim()) throw Error("A number is missing"); return v };
const long = v => { let n; given(v); try { n = BigInt(typeof v === "object" ? v.v : v) } catch { throw Error(`${v} is not a whole number`) } if (BigInt.asIntN(64, n) !== n) throw Error(`${n} doesn't fit into a long`); return n };
/** What can be called by name in the text. */
const CALLS = {
  ObjectId: s => { if (!/^[0-9a-f]{24}$/i.test(s)) throw Error("An ObjectId needs 24 hex digits"); return new Id(s.toLowerCase()) },
  Date: s => { const d = s === undefined ? new Date() : new Date(typeof s === "bigint" ? Number(s) : s); if (isNaN(d)) throw Error("That is not a date"); return d },
  // as in the shell, a time without a zone is UTC here, where JavaScript takes it as local
  ISODate: s => {
    const day = /^(\d{4})-(\d\d)-(\d\d)(?!\d)/.exec(s), last = day && new Date(Date.UTC(2000 + day[1] % 400, +day[2], 0)).getUTCDate();
    if (day && +day[3] > last) throw Error("There is no such day");
    return CALLS.Date(/^\d{4}-\d\d-\d\d[T ]\d\d:\d\d(:\d\d(\.\d+)?)?$/.test(s) ? `${s}Z` : s);
  },
  Long: long,
  Int32: v => { if (Number(given(v)) !== (Number(v) | 0)) throw Error(`${v} doesn't fit into an int`); return Number(v) },
  Double: v => { const n = Number(given(v)); if (isNaN(n) && !/^(NaN|)$/.test(typeof v === "string" ? v.trim() : "")) throw Error(`${v} is not a number`); return double(n) },
  Decimal128: s => { const d = new Decimal(typeof s === "string" ? s : String(s)); decimalBytes(d.text); return d },
  UUID: s => { const h = String(s).replaceAll("-", ""); if (!/^[0-9a-f]{32}$/i.test(h)) throw Error("A UUID needs 32 hex digits"); return new Raw(5, joined(words32(16), [4], unhex(h))) },
  BinData: (kind, s) => { if (!(Number.isInteger(kind) && kind >= 0 && kind < 256)) throw Error("The kind of binary data is a number from 0 to 255"); const b = unbase64(s); return new Raw(5, joined(words32(b.length), [kind], b)) },
  Timestamp: (t, i) => {
    if (![t, i].every(n => Number.isInteger(Number(given(n))) && n >= 0 && n < 2 ** 32)) throw Error("The two numbers of a Timestamp go from 0 to 4294967295");
    return new Raw(17, words32(Number(i), Number(t)));
  },
  RegExp: regex,
  MinKey: () => new Raw(255, new Uint8Array()),
  MaxKey: () => new Raw(127, new Uint8Array()),
  Raw: (type, s) => new Raw(type, unbase64(s)),
};
Object.assign(CALLS, { NumberLong: CALLS.Long, NumberInt: CALLS.Int32, NumberDecimal: CALLS.Decimal128 });
const WORDS = new Map([["true", true], ["false", false], ["null", null], ["NaN", NaN], ["Infinity", Infinity]]);

/** Reads what a person writes in the shell: names without quotes, either kind of quotes, /patterns/ and a last comma are fine. */
function parse(s) {
  let i = 0;
  const bad = why => { throw Error(`${why} at character ${i + 1}.`) };
  const space = () => { i += /^(?:\s|\/\/.*|\/\*[^]*?\*\/)*/.exec(s.slice(i, i + 9999))[0].length };
  const next = () => { space(); return s[i] };
  const match = r => { r.lastIndex = i; const m = r.exec(s); if (m) i = r.lastIndex; return m };
  const string = () => {
    const m = match(/"((?:[^"\\\n]|\\[^])*)"|'((?:[^'\\\n]|\\[^])*)'/y);
    if (!m) bad(`This text has no ${s[i]} at its end`);
    return (m[1] ?? m[2]).replace(/\\(?:u\{([0-9a-f]+)\}|u([0-9a-f]{4})|x([0-9a-f]{2})|([^]))/gi, (_, a, b, c, d) => d ? { n: "\n", t: "\t", r: "\r", b: "\b", f: "\f", v: "\v", 0: "\0" }[d] ?? d : String.fromCodePoint(parseInt(a || b || c, 16)));
  };
  const list = (end, one) => {
    i++;
    while (next() !== end) {
      if (i >= s.length) bad(`Expected ${end}`);
      one();
      if (next() === ",") i++; else if (s[i] !== end) bad(`Expected , or ${end}`);
    }
    i++;
  };
  const number = () => {
    const m = match(/[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?/iy);
    if (!m) return;
    if (/[.e]/i.test(m[0])) { if (!isFinite(m[0])) { i -= m[0].length; bad(`${m[0]} is too large for a double`) } return double(+m[0]) }
    const n = BigInt(m[0].replace("+", ""));
    return m[0] === "-0" ? -0 : BigInt.asIntN(32, n) === n ? Number(n) : BigInt.asIntN(64, n) === n ? n : new Double(Number(n));
  };
  const value = () => {
    const c = next();
    if (c === "{") {
      const o = new Map();
      list("}", () => {
        const from = i, key = /["']/.test(s[i]) ? string() : (match(/[\w$.]+/y) || bad("Expected a field name"))[0];
        if (o.has(key)) { i = from; bad(`There are two fields ${key}`) }
        if (next() !== ":") bad(`Expected : after ${key}`);
        i++;
        o.set(key, value());
      });
      return o;
    }
    if (c === "[") { const a = []; list("]", () => a.push(value())); return a }
    if (c === '"' || c === "'") return string();
    if (c === "/") { const m = match(/\/((?:[^/\\\n]|\\.)+)\/([a-z]*)/y) || bad("This pattern has no / at its end"); return regex(m[1], m[2]) }
    if (match(/-Infinity\b/y)) return -Infinity;
    const n = number();
    if (n !== undefined) return n;
    const from = i, word = (match(/new\s+(?=\w)/y), match(/\w+/y) || bad("Expected a value"))[0];
    if (WORDS.has(word)) return WORDS.get(word);
    if (!Object.hasOwn(CALLS, word) || next() !== "(") { i = from; bad(`${word} needs quotes`) }
    const args = [];
    list(")", () => args.push(value()));
    try { return CALLS[word](...args) } catch (e) { i = from; bad(e.message.replace(/\.$/, "")) }
  };
  const v = value();
  if (next() !== undefined) bad("There is more text than expected");
  return v;
}
/** The same for something that has to be a document. */
function parseDoc(s, what = "A document") {
  const v = s.trim() ? parse(s) : new Map();
  if (!(v instanceof Map)) throw Error(`${what} starts with {.`);
  return v;
}
if (typeof module === "object") module.exports = { decode, encode, show, parse };
