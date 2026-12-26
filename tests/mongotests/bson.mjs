// BSON as MongoDB's test shell sees it: its data types, both directions, and the order of values.
import {Buffer} from "node:buffer";
import crypto from "node:crypto";

const bad = (msg, code = 2) => Object.assign(new Error(msg), {code});
const hide = (o, k, value) => Object.defineProperty(o, k, {value, enumerable: false, writable: true, configurable: true});
export const INTS = Symbol("fields that were 32-bit integers"), RAW = Symbol("bytes"), VALUE = Symbol("value");
/** A type that can be called with and without `new`. */
function type(name, init) {
    const f = {[name]: function (...args) { const o = new.target || this instanceof f ? this : Object.create(f.prototype); return init.call(o, ...args) ?? o; }}[name];
    return f;
}
const I64 = (v) => BigInt.asIntN(64, v), limit = 2n ** 63n;

// ---- Decimal128
const EXP_MIN = -6176, EXP_MAX = 6111, DIGITS = 34;
/** From text to {neg, special, digits, exp}. `flags` tells what was lost. */
export function decParse(s, flags = {}) {
    const m = /^([+-])?(?:(\d+)(?:\.(\d*))?|\.(\d+))(?:[eE]([+-]?\d+))?$/.exec(s);
    if (!m) {
        const w = /^([+-])?(inf|infinity|nan)$/i.exec(s);
        if (!w) { flags.invalid = true; return {neg: false, special: "NaN", digits: 0n, exp: 0}; }
        return {neg: w[1] == "-", special: /nan/i.test(w[2]) ? "NaN" : "Infinity", digits: 0n, exp: 0};
    }
    const frac = m[3] ?? m[4] ?? "", neg = m[1] == "-";
    let digits = BigInt((m[2] ?? "") + frac || "0"), exp = Math.max(-1e9, Math.min(1e9, Number(m[5] ?? 0))) - frac.length;
    return decFit(neg, digits, exp, flags);
}
function decFit(neg, digits, exp, flags = {}) {
    const cut = (n) => {   // round half to even
        const p = 10n ** BigInt(n), rest = digits % p; digits /= p; exp += n;
        if (rest) { flags.inexact = true; if (rest * 2n > p || (rest * 2n == p && digits & 1n)) digits++; }
    };
    if (digits.toString().length > DIGITS) cut(digits.toString().length - DIGITS);
    if (digits.toString().length > DIGITS) cut(1);
    if (exp < EXP_MIN) { const n = EXP_MIN - exp; if (n > 40) { if (digits) flags.inexact = flags.underflow = true; digits = 0n; exp = EXP_MIN; } else { cut(n); if (flags.inexact) flags.underflow = true; } }
    if (exp > EXP_MAX) {
        if (!digits) exp = EXP_MAX;
        else { const n = exp - EXP_MAX; if (digits.toString().length + n > DIGITS) { flags.overflow = true; return {neg, special: "Infinity", digits: 0n, exp: 0}; } digits *= 10n ** BigInt(n); exp = EXP_MAX; }
    }
    return {neg, special: null, digits, exp};
}
export function decText(d) {
    if (d.special) return d.special == "NaN" ? "NaN" : (d.neg ? "-" : "") + "Infinity";
    const s = d.digits.toString(), adj = d.exp + s.length - 1, sign = d.neg ? "-" : "";
    if (d.exp <= 0 && adj >= -6) {
        if (!d.exp) return sign + s;
        const p = s.length + d.exp;
        return sign + (p > 0 ? s.slice(0, p) + "." + s.slice(p) : "0." + "0".repeat(-p) + s);
    }
    return sign + s[0] + (s.length > 1 ? "." + s.slice(1) : "") + "E" + (adj < 0 ? "-" : "+") + Math.abs(adj);
}
function decBytes(d) {
    const top = d.neg ? 1n << 127n : 0n;
    const v = d.special == "NaN" ? top | 0x1fn << 122n : d.special ? top | 0x1en << 122n : top | BigInt(d.exp - EXP_MIN) << 113n | d.digits;
    const b = Buffer.alloc(16); b.writeBigUInt64LE(v & 0xffffffffffffffffn, 0); b.writeBigUInt64LE(v >> 64n, 8); return b;
}
function decRead(b, at) {
    const v = b.readBigUInt64LE(at + 8) << 64n | b.readBigUInt64LE(at), neg = !!(v >> 127n), top = v >> 122n & 0x1fn;
    if (top == 0x1fn) return {neg, special: "NaN", digits: 0n, exp: 0};
    if (top == 0x1en) return {neg, special: "Infinity", digits: 0n, exp: 0};
    if (v >> 125n & 3n && (v >> 125n & 3n) == 3n) return {neg, special: null, digits: 0n, exp: Number(v >> 111n & 0x3fffn) + EXP_MIN};
    const digits = v & (1n << 113n) - 1n;
    return {neg, special: null, digits: digits.toString().length > DIGITS ? 0n : digits, exp: Number(v >> 113n & 0x3fffn) + EXP_MIN};
}
const decOfDouble = (x) => decParse(x === 0 ? Object.is(x, -0) ? "-0" : "0" : Number.isFinite(x) ? x.toPrecision(15) : String(x));

// ---- The types
export const NumberLong = type("NumberLong", function (...a) {
    if (a.length > 1 && a.length != 3) throw bad("NumberLong needs 0, 1 or 3 arguments");
    let v = 0n; const x = a[0];
    if (a.length == 3) {
        if (a.some((y) => typeof y != "number")) throw bad("NumberLong's three arguments must be numbers");
        for (const [y, n] of [[a[1], "top"], [a[2], "bottom"]]) if (!Number.isInteger(y) || y < 0 || y > 0xffffffff) throw bad(`${n} must be a 32 bit unsigned number`);
        v = BigInt(a[1]) << 32n | BigInt(a[2]);
    } else if (typeof x == "number") {
        if (!Number.isInteger(x) || x >= 2 ** 63 || x < -(2 ** 63)) throw bad("number passed to NumberLong must be representable as an int64_t");
        v = BigInt(x);
    } else if (typeof x == "bigint") v = x;
    else if (typeof x == "string") {
        if (!/^\s*[+-]?\d+$/.test(x) || BigInt(x.replace("+", "")) >= limit || BigInt(x.replace("+", "")) < -limit) throw bad("could not convert string to long long");
        v = BigInt(x.replace("+", ""));
    } else if (x instanceof NumberLong) v = x[VALUE];
    else if (a.length) v = BigInt(Math.trunc(Number(x)) || 0);
    hide(this, VALUE, I64(v));
});
const longOf = (o) => o[VALUE] ?? 0n;
Object.assign(NumberLong.prototype, {
    toNumber() { return Number(longOf(this)); }, valueOf() { return Number(longOf(this)); },
    toString() { const v = longOf(this); return v <= -(2n << 30n) || v >= 2n << 30n ? `NumberLong("${v}")` : `NumberLong(${v})`; },
    toJSON() { return {$numberLong: String(longOf(this))}; },
    compare(o) { if (!(o instanceof NumberLong) || arguments.length != 1) throw bad("NumberLong.compare() argument must be a NumberLong"); const a = longOf(this), b = longOf(o); return a < b ? -1 : a > b ? 1 : 0; },
});
for (const [k, get] of Object.entries({floatApprox() { return Number(longOf(this)); }, exactValueString() { return String(longOf(this)); },
    top() { return Number(BigInt.asUintN(64, longOf(this)) >> 32n); }, bottom() { return Number(longOf(this) & 0xffffffffn); }}))
    Object.defineProperty(NumberLong.prototype, k, {get, enumerable: true, configurable: true});

export const NumberInt = type("NumberInt", function (...a) {
    if (a.length > 1) throw bad("NumberInt needs 0 or 1 arguments");
    const x = a[0]; if (typeof x == "string" && !/^\s*[+-]?[\d.]+(e[+-]?\d+)?\s*$/i.test(x)) throw bad("could not convert string to int");
    hide(this, VALUE, a.length ? Number(x) | 0 : 0);
});
Object.assign(NumberInt.prototype, {toNumber() { return this[VALUE] ?? 0; }, valueOf() { return this[VALUE] ?? 0; }, toString() { return `NumberInt(${this[VALUE] ?? 0})`; }, toJSON() { return this[VALUE] ?? 0; }});

export const NumberDecimal = type("NumberDecimal", function (...a) {
    if (a.length > 1) throw bad("NumberDecimal takes 0 or 1 arguments");
    const x = a[0]; let d = {neg: false, special: null, digits: 0n, exp: 0};
    if (typeof x == "number") d = decOfDouble(x);
    else if (x instanceof NumberInt || x instanceof NumberLong) d = decParse(String(x[VALUE]));
    else if (x instanceof NumberDecimal) d = x[VALUE];
    else if (typeof x == "string") {
        const f = {}; d = decParse(x, f);
        if (f.invalid) throw bad("Input is not a valid Decimal128 value.");
        if (f.inexact) throw bad("Input out of range of Decimal128 value (inexact).");
        if (f.overflow) throw bad("Input out of range of Decimal128 value (overflow).");
    } else if (a.length) throw bad("Unable to write Decimal128 value.");
    hide(this, VALUE, d);
});
const makeDec = (d) => hide(Object.create(NumberDecimal.prototype), VALUE, d);
Object.assign(NumberDecimal.prototype, {toString() { return `NumberDecimal("${decText(this[VALUE] ?? decParse("0"))}")`; }, toJSON() { return {$numberDecimal: decText(this[VALUE])}; }});

const oidSeed = crypto.randomBytes(5); let oidCount = crypto.randomBytes(3).readUIntBE(0, 3);
export const ObjectId = type("ObjectId", function (...a) {
    if (a.length > 1) throw bad("ObjectId needs 0 or 1 arguments");
    let hex = a[0] instanceof ObjectId ? a[0][VALUE] : a[0];
    if (!a.length) { const b = Buffer.alloc(12); b.writeUInt32BE(Date.now() / 1000 >>> 0); oidSeed.copy(b, 4); b.writeUIntBE(oidCount = oidCount + 1 & 0xffffff, 9, 3); hex = b.toString("hex"); }
    if (typeof hex != "string" || !/^[0-9a-f]{24}$/i.test(hex)) throw bad("invalid object id: length");
    hide(this, VALUE, hex.toLowerCase());
});
Object.defineProperty(ObjectId.prototype, "str", {get() { return this[VALUE]; }, enumerable: true, configurable: true});
ObjectId.prototype.toJSON = function () { return {$oid: this[VALUE]}; };

export const Timestamp = type("Timestamp", function (...a) {
    if (a.length != 0 && a.length != 2) throw bad("Timestamp needs 0 or 2 arguments");
    [this.t, this.i] = a.length ? [stamp(a[0], "Timestamp time (seconds)"), stamp(a[1], "Timestamp increment")] : [0, 0];
});
function stamp(v, what) {
    if (typeof v != "number" && !(v instanceof NumberLong) && !(v instanceof NumberInt)) throw bad(`${what} must be a number`);
    v = Number(v); if (!(v >= 0 && v <= 4294967295)) throw bad(`${what} must be non-negative and not greater than 4294967295, got ${v}`); return v;
}
Timestamp.prototype.toJSON = function () { return {$timestamp: {t: this.t, i: this.i}}; };

export const BinData = type("BinData", function (...a) {
    if (a.length != 2) throw bad("BinData takes 2 arguments -- BinData(subtype,data)");
    if (typeof a[0] != "number" || a[0] < 0 || a[0] > 255) throw bad("BinData subtype must be a Number between 0 and 255 inclusive");
    if (typeof a[1] != "string") throw bad("BinData data must be a String");
    if (a[1].length % 4 || !/^[A-Za-z0-9+/]*={0,2}$/.test(a[1])) throw bad("invalid base64", 40537);
    Object.defineProperty(this, "len", {value: Buffer.from(a[1], "base64").length, enumerable: true});
    Object.defineProperty(this, "type", {value: a[0], enumerable: true});
    hide(this, VALUE, a[1]);
});
const uuidText = (b) => b.toString("hex").replace(/^(.{8})(.{4})(.{4})(.{4})/, "$1-$2-$3-$4-");
Object.assign(BinData.prototype, {
    base64() { return this[VALUE]; }, hex() { return Buffer.from(this[VALUE], "base64").toString("hex"); },
    toString() { return this.type == 4 && this.len == 16 ? `UUID("${uuidText(Buffer.from(this[VALUE], "base64"))}")` : `BinData(${this.type},"${this[VALUE]}")`; },
    toJSON() { return {$binary: this[VALUE], $type: this.type.toString(16).padStart(2, "0")}; },
});
export function HexData(t, hex) {
    if (arguments.length != 2) throw bad("HexData needs 2 arguments");
    if (typeof t != "number" || t < 0 || t > 255) throw bad("HexData subtype must be a Number between 0 and 255 inclusive");
    if (typeof hex != "string" || hex.length % 2 || !/^[0-9a-f]*$/i.test(hex)) throw bad("HexData needs pairs of hex digits");
    return new BinData(t, Buffer.from(hex, "hex").toString("base64"));
}
export function MD5(s) { if (String(s).length != 32) throw bad("MD5 string must have 32 characters"); return HexData(5, s); }
export function UUID(s) {
    if (!arguments.length) s = crypto.randomUUID();
    if (String(s).length == 32) return HexData(3, s);
    if (!/^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(s)) throw bad(`Invalid UUID string: ${s}`, 207);
    return HexData(4, s.replaceAll("-", ""));
}

export const Code = type("Code", function (code = "", scope) { this.code = String(code); if (scope !== undefined) this.scope = scope; });
Code.prototype.toString = function () { return `Code({"code":${JSON.stringify(this.code)},"scope":${JSON.stringify(this.scope ?? null)}})`; };
export const DBPointer = type("DBPointer", function (ns, id) {
    if (arguments.length != 2 || typeof ns != "string" || !(id instanceof ObjectId)) throw bad("DBPointer needs a name and an ObjectId");
    this.ns = ns; this.id = id;
});
export const DBRef = type("DBRef", function (ref, id, db) {
    if (arguments.length < 2 || arguments.length > 3) throw bad("DBRef needs 2 or 3 arguments");
    if (typeof ref != "string") throw bad("DBRef 1st parameter must be a string");
    this.$ref = ref; this.$id = id;
    if (arguments.length == 3) { if (typeof db != "string") throw bad("DBRef 3rd parameter must be a string"); this.$db = db; }
});
/** MinKey and MaxKey are single values that can also be called to get themselves. */
function edge(name) {
    const f = {[name]: function () { return f; }}[name];
    Object.setPrototypeOf(f, Object.create(Function.prototype, {tojson: {value: () => `{ "$${name[0].toLowerCase() + name.slice(1)}" : 1 }`}, toJSON: {value: () => ({[`$${name[0].toLowerCase() + name.slice(1)}`]: 1})}}));
    Object.defineProperty(f, Symbol.hasInstance, {value: (x) => x === f}); return f;
}
export const MinKey = edge("MinKey"), MaxKey = edge("MaxKey");

// ---- Writing
class Out {
    constructor() { this.b = Buffer.allocUnsafe(1024); this.n = 0; }
    room(k) { if (this.n + k > this.b.length) { const b = Buffer.allocUnsafe(Math.max(this.b.length * 2, this.n + k)); this.b.copy(b, 0, 0, this.n); this.b = b; } }
    u8(v) { this.room(1); this.b[this.n++] = v; }
    i32(v) { this.room(4); this.b.writeInt32LE(v | 0, this.n); this.n += 4; }
    u32(v) { this.room(4); this.b.writeUInt32LE(v, this.n); this.n += 4; }
    i64(v) { this.room(8); this.b.writeBigInt64LE(I64(v), this.n); this.n += 8; }
    f64(v) { this.room(8); this.b.writeDoubleLE(v, this.n); this.n += 8; }
    raw(b) { this.room(b.length); b.copy(this.b, this.n); this.n += b.length; }
    cstr(s) { const k = Buffer.byteLength(s); this.room(k + 1); this.b.write(s, this.n); this.n += k; this.b[this.n++] = 0; }
    str(s) { const k = Buffer.byteLength(s); this.i32(k + 1); this.cstr(s); }
}
function name(o, t, k) { o.u8(t); if (k.includes("\0")) throw bad("JavaScript property (name) contains a null char which is not allowed in BSON.", 16985); o.cstr(k); }
function field(o, k, v, isInt, depth) {
    if (depth > 200) throw bad("Exceeded depth limit of 250 when converting js object to BSON. Do you have a cycle?", 17279);
    switch (typeof v) {
        case "number": if (isInt && Number.isInteger(v) && Math.abs(v) < 2 ** 31) { name(o, 16, k); o.i32(v); } else { name(o, 1, k); o.f64(v); } return;
        case "string": name(o, 2, k); o.str(v); return;
        case "boolean": name(o, 8, k); o.u8(+v); return;
        case "undefined": name(o, 6, k); return;
        case "bigint": name(o, 18, k); o.i64(v); return;
        case "function":
            if (v === MinKey) name(o, 255, k); else if (v === MaxKey) name(o, 127, k);
            else { name(o, 13, k); o.str(v[RAW] ?? Function.prototype.toString.call(v)); }
            return;
        case "symbol": throw bad(`unable to convert JavaScript property to mongo element ${k}`, 16662);
    }
    if (v === null) return name(o, 10, k);
    if (Array.isArray(v)) { name(o, 4, k); return doc(o, v, depth + 1); }
    if (v instanceof Date) { name(o, 9, k); const t = v.getTime(); return o.i64(Number.isNaN(t) ? -limit : BigInt(t)); }
    if (v instanceof RegExp) { name(o, 11, k); o.cstr(v[RAW] ?? (v.source == "(?:)" ? "" : v.source)); return o.cstr([...v.flags].filter((f) => f != "d").sort().join("")); }
    if (v instanceof NumberLong) { name(o, 18, k); return o.i64(longOf(v)); }
    if (v instanceof NumberInt) { name(o, 16, k); return o.i32(v[VALUE] ?? 0); }
    if (v instanceof NumberDecimal) { name(o, 19, k); return o.raw(decBytes(v[VALUE])); }
    if (v instanceof ObjectId) { name(o, 7, k); return o.raw(Buffer.from(v[VALUE], "hex")); }
    if (v instanceof Timestamp) {
        if (!Object.hasOwn(v, "t")) throw bad("Malformed timestamp in JavaScript: missing timestamp field, 't'", 6900900);
        if (!Object.hasOwn(v, "i")) throw bad("Malformed timestamp in JavaScript: missing increment field, 'i'", 6900901);
        name(o, 17, k); o.u32(stamp(v.i, "Timestamp increment")); return o.u32(stamp(v.t, "Timestamp time (seconds)"));
    }
    if (v instanceof BinData) { name(o, 5, k); const b = Buffer.from(v[VALUE], "base64"); o.i32(b.length); o.u8(v.type); return o.raw(b); }
    if (v instanceof DBPointer) { name(o, 12, k); o.str(v.ns); return o.raw(Buffer.from(v.id[VALUE], "hex")); }
    if (v instanceof Code) {
        if (typeof v.code != "string") throw bad("code must be a string");
        if (v.scope && typeof v.scope == "object") { name(o, 15, k); const at = o.n; o.i32(0); o.str(v.code); doc(o, v.scope, depth + 1); o.b.writeInt32LE(o.n - at, at); return; }
        name(o, 13, k); return o.str(v.code);
    }
    name(o, 3, k); doc(o, v, depth + 1);
}
function doc(o, d, depth) {
    if (d[RAW]) return o.raw(d[RAW]);
    const at = o.n, ints = d[INTS]; o.i32(0);
    if (Array.isArray(d)) for (let i = 0; i < d.length; i++) field(o, String(i), d[i], ints?.has(String(i)), depth);
    else {
        const keys = []; for (const k in d) if (Object.hasOwn(d, k)) keys.push(k);
        if (depth == 0 && keys.includes("_id") && keys[0] != "_id" && o.idFirst) { keys.splice(keys.indexOf("_id"), 1); keys.unshift("_id"); }
        for (const k of keys) field(o, k, d[k], ints?.has(k), depth);
    }
    o.u8(0); o.b.writeInt32LE(o.n - at, at);
}
export function encode(d) { const o = new Out(); doc(o, d ?? {}, 0); return o.b.subarray(0, o.n); }
/** A document from names and values in turn; the same name may come twice. */
export function fromPairs(args) {
    const o = new Out(); o.i32(0); for (let i = 0; i < args.length; i += 2) field(o, String(args[i]), args[i + 1], false, 0);
    o.u8(0); o.b.writeInt32LE(o.n, 0); return fromRaw(Buffer.from(o.b.subarray(0, o.n)));
}
export const fromRaw = (bytes) => hide(decode(bytes), RAW, bytes);

// ---- Reading
const text = (b, from, to) => b.toString("utf8", from, to);
export function decode(b, at = 0, list = false) {
    const out = list ? [] : {}, end = at + b.readInt32LE(at) - 1; let ints = null, p = at + 4, first = true, ref = false;
    while (p < end) {
        const t = b[p++], z = b.indexOf(0, p), k = text(b, p, z); p = z + 1;
        let v; [v, p] = value(b, t, p);
        if (!list) { if (first) ref = k == "$ref" && t == 2; else if (ref === true) ref = k == "$id" ? "yes" : false; }
        first = false;
        if (!list && Object.hasOwn(out, k)) continue;
        if (k == "__proto__") Object.defineProperty(out, k, {value: v, enumerable: true, writable: true, configurable: true}); else if (list) out.push(v); else out[k] = v;
        if (t == 16) (ints ??= new Set()).add(k);
    }
    if (ints) hide(out, INTS, ints);
    return ref == "yes" ? Object.setPrototypeOf(out, DBRef.prototype) : out;
}
/** How to turn the text of a function into one; the shell sets it, so that such functions can import modules. */
export const hooks = {compile: eval};
function func(code) {
    let f; try { f = hooks.compile(`(${code}\n)`); } catch { /* below */ }
    if (typeof f != "function") try { f = new Function(/\breturn\b|;/.test(code) ? code : `return ${code}`); } catch { return new Code(code); }
    hide(f, "toString", () => code); return hide(f, RAW, code);
}
function value(b, t, p) {
    switch (t) {
        case 1: return [b.readDoubleLE(p), p + 8];
        case 2: case 14: { const n = b.readInt32LE(p); return [text(b, p + 4, p + 3 + n), p + 4 + n]; }
        case 3: return [decode(b, p), p + b.readInt32LE(p)];
        case 4: return [decode(b, p, true), p + b.readInt32LE(p)];
        case 5: { const e = p + 5 + b.readInt32LE(p); return [new BinData(b[p + 4], b.toString("base64", p + 5, e)), e]; }
        case 6: return [undefined, p];
        case 7: return [new ObjectId(b.toString("hex", p, p + 12)), p + 12];
        case 8: return [b[p] != 0, p + 1];
        case 9: return [new Date(Number(b.readBigInt64LE(p))), p + 8];
        case 10: return [null, p];
        case 11: {
            const z = b.indexOf(0, p), y = b.indexOf(0, z + 1), s = text(b, p, z), f = text(b, z + 1, y); let r;
            try { r = new RegExp(s, f); } catch { try { r = new RegExp(s, f.replace(/[^gimsuy]/g, "")); } catch { r = new RegExp(s.replace(/[\\^$.*+?()[\]{}|/]/g, "\\$&")); } }
            return [hide(r, RAW, s), y + 1];
        }
        case 12: { const n = b.readInt32LE(p), q = p + 4 + n; return [new DBPointer(text(b, p + 4, q - 1), new ObjectId(b.toString("hex", q, q + 12))), q + 12]; }
        case 13: { const n = b.readInt32LE(p); return [func(text(b, p + 4, p + 3 + n)), p + 4 + n]; }
        case 15: { const n = b.readInt32LE(p + 4); return [func(text(b, p + 8, p + 7 + n)), p + b.readInt32LE(p)]; }
        case 16: return [b.readInt32LE(p), p + 4];
        case 17: return [new Timestamp(b.readUInt32LE(p + 4), b.readUInt32LE(p)), p + 8];
        case 18: return [new NumberLong(b.readBigInt64LE(p)), p + 8];
        case 19: return [makeDec(decRead(b, p)), p + 16];
        case 127: return [MaxKey, p];
        case 255: return [MinKey, p];
    }
    throw bad(`can't handle type: ${t}`, 16661);
}

// ---- Order
const CLASS = {255: -1, 6: 0, 10: 5, 1: 10, 16: 10, 18: 10, 19: 10, 2: 15, 14: 15, 3: 20, 4: 25, 5: 30, 7: 35, 8: 40, 9: 45, 17: 47, 11: 50, 12: 55, 13: 60, 15: 65, 127: 127};
function elements(b, at = 0) {
    const out = [], end = at + b.readInt32LE(at) - 1; let p = at + 4;
    while (p < end) { const t = b[p++], z = b.indexOf(0, p), k = text(b, p, z), from = z + 1; const to = skip(b, t, from); out.push({t, k, from, to}); p = to; }
    return out;
}
function skip(b, t, p) {
    switch (t) {
        case 1: case 9: case 17: case 18: return p + 8; case 2: case 13: case 14: return p + 4 + b.readInt32LE(p);
        case 3: case 4: case 15: return p + b.readInt32LE(p); case 5: return p + 5 + b.readInt32LE(p); case 7: return p + 12; case 8: return p + 1;
        case 11: return b.indexOf(0, b.indexOf(0, p) + 1) + 1; case 12: return p + 16 + b.readInt32LE(p); case 16: return p + 4; case 19: return p + 16; default: return p;
    }
}
const cmp = (a, b) => a < b ? -1 : a > b ? 1 : 0;
/** A number as {nan, inf} or an exact fraction n * 10^e * 2^q. */
function exact(b, e) {
    if (e.t == 16) return {n: BigInt(b.readInt32LE(e.from)), e: 0, q: 0};
    if (e.t == 18) return {n: b.readBigInt64LE(e.from), e: 0, q: 0};
    if (e.t == 19) { const d = decRead(b, e.from); return d.special == "NaN" ? {nan: 1} : d.special ? {inf: d.neg ? -1 : 1} : {n: d.neg ? -d.digits : d.digits, e: d.digits ? d.exp : 0, q: 0}; }
    const x = b.readDoubleLE(e.from); if (Number.isNaN(x)) return {nan: 1}; if (!Number.isFinite(x)) return {inf: Math.sign(x)};
    if (!x) return {n: 0n, e: 0, q: 0};
    const bits = b.readBigUInt64LE(e.from), ex = Number(bits >> 52n & 0x7ffn), m = (bits & (1n << 52n) - 1n) | (ex ? 1n << 52n : 0n);
    return {n: x < 0 ? -m : m, e: 0, q: (ex || 1) - 1075};
}
function numbers(x, y) {
    if (x.nan || y.nan) return (x.nan ? 0 : 1) - (y.nan ? 0 : 1);
    if (x.inf || y.inf) return cmp(x.inf ?? 0, y.inf ?? 0);
    const e = Math.min(x.e, y.e), q = Math.min(x.q, y.q), up = (v) => v.n * 10n ** BigInt(v.e - e) * 2n ** BigInt(v.q - q);
    return cmp(up(x), up(y));
}
function compareElements(a, x, b, y, opts, named = opts.names) {
    const c = cmp(CLASS[x.t], CLASS[y.t]); if (c) return c;
    if (named) { const n = cmp(x.k, y.k); if (n) return n; }
    switch (CLASS[x.t]) {
        case 10: return x.t == 1 && y.t == 1 ? numbersFast(a.readDoubleLE(x.from), b.readDoubleLE(y.from)) : numbers(exact(a, x), exact(b, y));
        case 15: case 60: return Buffer.compare(a.subarray(x.from + 4, x.to), b.subarray(y.from + 4, y.to));
        case 20: return compareDocs(a, b, x.from, y.from, opts);
        case 25: return compareDocs(a, b, x.from, y.from, opts, true);
        case 30: return cmp(a.readInt32LE(x.from), b.readInt32LE(y.from)) || Buffer.compare(a.subarray(x.from + 4, x.to), b.subarray(y.from + 4, y.to));
        case 45: return cmp(a.readBigInt64LE(x.from), b.readBigInt64LE(y.from));
        case 47: return cmp(a.readBigUInt64LE(x.from), b.readBigUInt64LE(y.from));
        case -1: case 127: case 0: case 5: return 0;
        default: return Buffer.compare(a.subarray(x.from, x.to), b.subarray(y.from, y.to));
    }
}
const numbersFast = (x, y) => Number.isNaN(x) || Number.isNaN(y) ? (Number.isNaN(x) ? 0 : 1) - (Number.isNaN(y) ? 0 : 1) : cmp(x, y);
/** Options: `names` compares field names, `unordered` lets fields come in any order, `lists` lets array elements too. */
export function compareDocs(a, b, pa = 0, pb = 0, opts = {names: true}, array = false) {
    const x = elements(a, pa), y = elements(b, pb);
    if (array && opts.lists) { x.sort((p, q) => compareElements(a, p, a, q, opts, false)); y.sort((p, q) => compareElements(b, p, b, q, opts, false)); }
    else if (!array && opts.unordered) { x.sort((p, q) => cmp(p.k, q.k)); y.sort((p, q) => cmp(p.k, q.k)); }
    for (let i = 0; i < Math.min(x.length, y.length); i++) { const c = compareElements(a, x[i], b, y[i], opts, opts.names && !array); if (c) return c; }
    return cmp(x.length, y.length);
}

// ---- Hashes, for hashed indexes
export function hashValue(v) {
    const b = encode({"": v}), md5 = crypto.createHash("md5"), i32 = (n) => { const o = Buffer.alloc(4); o.writeInt32LE(n); return o; };
    md5.update(i32(0));
    const one = (e, named) => {
        md5.update(i32(CLASS[e.t])); if (named) md5.update(Buffer.from(e.k + "\0"));
        if (e.t == 3 || e.t == 4) { for (const x of elements(b, e.from)) one(x, true); md5.update(i32(0)); }
        else if (CLASS[e.t] == 10) {
            const x = exact(b, e); let n = 0n;
            if (x.inf) n = x.inf > 0 ? limit - 1n : -limit; else if (!x.nan) { n = x.n * 10n ** BigInt(Math.max(0, x.e)) / 10n ** BigInt(Math.max(0, -x.e)); n = x.q < 0 ? n / 2n ** BigInt(-x.q) : n * 2n ** BigInt(x.q); n = n >= limit ? limit - 1n : n < -limit ? -limit : n; }
            const o = Buffer.alloc(8); o.writeBigInt64LE(n); md5.update(o);
        } else md5.update(b.subarray(e.from, e.to));
    };
    one(elements(b)[0], false);
    return new NumberLong(md5.digest().readBigInt64LE(0));
}
export const decimals = {
    limit(s) { const m = {max: "9.999999999999999999999999999999999E+6144", min: "1E-6176"}[s.toLowerCase().replace(/^[+-]/, "")]; if (!m) throw bad("max or min"); return new NumberDecimal((s[0] == "-" ? "-" : "") + m); },
    equal: (a, b) => !numbers(exact(encode({a}), elements(encode({a}))[0]), exact(encode({a: b}), elements(encode({a: b}))[0])),
    near(a, b, places = 15) {
        const x = a[VALUE], y = b[VALUE]; if (x.special || y.special) return x.special == y.special && (x.special == "NaN" || x.neg == y.neg);
        const e = Math.min(x.exp, y.exp), n = (d) => (d.neg ? -d.digits : d.digits) * 10n ** BigInt(d.exp - e), p = n(x), q = n(y), diff = p > q ? p - q : q - p, big = p < 0n ? -p : p;
        return diff == 0n || diff * 10n ** BigInt(places) < (big || 1n) * 10n;
    },
};
