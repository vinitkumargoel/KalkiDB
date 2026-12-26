"""Server-side JavaScript: $where, $function and $accumulator. A case written as text is the body of a function with one
argument, x, that gets the document {_id: 1, ..} of the collection t."""
import datetime, uuid
from bson import *
from bson.decimal128 import Decimal128

NOW = datetime.datetime(2024, 1, 2, 3, 4, 5, 678000)
OID = ObjectId('5f5b5c5d5e5f606162636465')
DATA = {
    't': [{'_id': 1, 'i': 5, 'l': Int64(7), 'big': Int64(2**60), 'f': 1.5, 's': 'héllo', 'n': None, 'b': True, 'dt': NOW, 'oid': OID, 'dec': Decimal128('1.50'),
           'bin': b'abc', 'uuid': Binary(uuid.UUID('00112233-4455-6677-8899-aabbccddeeff').bytes, 4), 'ts': Timestamp(5, 6), 're': Regex('a/b', 'im'),
           'min': MinKey(), 'max': MaxKey(), 'code': Code('function(){return 1}'), 'arr': [1, '2', [3], {'q': 4}], 'doc': {'a': 1, '2': 2, '1': 3, 'b': {'c': 1}},
           'ref': DBRef('c', 1), 'nan': float('nan'), 'inf': float('inf'), 'ea': [], 'ed': {}}],
    'q': [{'_id': i, 'qty': i % 7, 'price': i * 1.5, 'k': 'abc'[i % 3], 'tags': ['t%d' % j for j in range(i % 4)], 'at': NOW + datetime.timedelta(hours=i)} for i in range(20)],
    'odd': [{'_id': 1, 'a': 1}, {'_id': 2}, {'_id': 3, 'a': None}, {'_id': 4, 'a': 'x'}, {'_id': 5, 'a': [1, 2]}, {'_id': 6, 'a': {'b': 1}}, {'_id': 7, 'a': Int64(9)}, {'_id': 8, 'a': True}],
}

def fn(body, args, **k): return {'$function': {'body': body, 'args': args, 'lang': 'js', **k}}
def X(e): return ('t', [{'$project': {'_id': 0, 'r': e}}])
def js(text, *args): return X(fn('function(x){' + text + '}', list(args) or ['$$ROOT']))
def find(c, f, **k): return (c, {'find': f, 'sort': {'_id': 1}, **k})
def where(w, c='q'): return find(c, {'$where': w})
def acc(c='q', by='$k', **k):
    a = {'init': 'function(){return {n: 0, s: 0}}', 'accumulate': 'function(s, p){s.n++; s.s += p; return s}', 'accumulateArgs': ['$price'], 'merge': 'function(a, b){return {n: a.n + b.n, s: a.s + b.s}}', 'lang': 'js', **k}
    return (c, [{'$group': {'_id': by, 'r': {'$accumulator': {k: v for k, v in a.items() if v is not None}}}}, {'$sort': {'_id': 1}}])

LANGUAGE = r'''
return 1
return
return undefined
return null
return [undefined, null, , 3]
return {a: undefined, b: null, c: () => 1}
var a = 1, b = 2; return a + b
let a = 1; { let a = 2 } return a
const a = 1; a = 2; return a
const a = 1; try { a = 2 } catch (e) { return e.name + ": " + e.message }
try { b; let b = 1 } catch (e) { return e.name + ": " + e.message }
return typeof undeclared
undeclared
return undeclared.x
undeclared = 5; return undeclared
return f(); function f() { return 7 }
return typeof f; var f = 1
var f = function g(n) { return n ? n * g(n - 1) : 1 }; return f(5)
var r = []; for (var i = 0; i < 3; i++) r.push(() => i); return r.map(f => f())
var r = []; for (let i = 0; i < 3; i++) r.push(() => i); return r.map(f => f())
var r = []; for (let i = 0, n = 2; i < n; i++) { r.push(() => i); i += 0 } return r.map(f => f())
var r = []; for (const k in {a: 1, b: 2}) r.push(() => k); return r.map(f => f())
var r = []; for (const [k, v] of Object.entries({a: 1, b: 2})) r.push(k + v); return r
var r = []; for (var k in "abc") r.push(k); return r
var r = []; for (var k in [7, 8]) r.push(typeof k); return r
var r = []; for (k of new Set([1, 1, 2])) r.push(k); return r
var r = []; for (var i in {b: 1, a: 2, 1: 3, 0: 4}) r.push(i); return r
var i = 0; while (true) { if (++i > 5) break; if (i == 2) continue } return i
var i = 0; do { i++ } while (i < 5); return i
var n = 0; outer: for (var i = 0; i < 5; i++) for (var j = 0; j < 5; j++) { if (j == 3) continue outer; if (i == 3) break outer; n++ } return n
a: { break a; } return 5
switch (3) { case 1: return "a"; case 3: case 4: return "b"; default: return "c" }
switch ("x") { default: return "d"; case 1: return 1 }
var r = []; switch (1) { case 1: r.push(1); case 2: r.push(2); break; case 3: r.push(3) } return r
switch (1) { case 1: let q = 5; return q }
try { throw 1 } catch (e) { return e } finally { }
try { return 1 } finally { return 2 }
var a = 0; function f() { try { return a } finally { a = 5 } } return [f(), a]
for (var i = 0; i < 3; i++) { try { continue } finally { if (i == 1) break } } return i
try { try { throw 1 } finally { throw 2 } } catch (e) { return e }
try { throw {a: 1} } catch ({a}) { return a }
try { throw 5 } catch { return "none" }
return ((a, b = a + 1, ...c) => [a, b, c])(1, undefined, 3, 4)
return (function (a, b) { return arguments.length + a })(1, 2, 3)
return (function (a) { arguments[0] = 9; return a })(1)
return (function (a) { "use strict"; arguments[0] = 9; return a })(1)
return (function () { "use strict"; return this })()
return (function () { return typeof this }).call(5)
return (function () { "use strict"; return typeof this }).call(5)
return (function (a, b = 2, c) { }).length
return Math.max(...[1, 5, 3], ...new Set([9]))
return [...'a😀b', ...[1, 2]]
return {...{a: 1, b: 2}, b: 3, ...null, ...'hi'}
var {a, b: {c = 5, ...rest}, ...others} = {a: 1, b: {d: 2, e: 3}, f: 4, g: 5}; return {a, c, rest, others}
var [a, , b = 3, ...c] = [1, 2, undefined, 4, 5]; return [a, b, c]
var a = 1, b = 2; [a, b] = [b, a]; return [a, b]
var o = {}; ({a: o.x, b: [o.y]} = {a: 1, b: [2]}); return o
function f({a = 1, b} = {}) { return [a, b] } return [f(), f({a: 5, b: 6})]
var {[`k${1}`]: z} = {k1: 5}; return z
var {length} = "abc"; return length
var a = null; return a?.b.c.d
var a = {b: {c() { return this.d }, d: 4}}; return [a?.b?.c(), a.x?.(), a.x?.y.z, a?.["b"].d]
return delete x?.i
return [null ?? 1, 0 ?? 1, 0 || 1, 5 && 6]
var a = null, b = 0, c = 1; a ??= 5; b ||= 6; c &&= 7; return [a, b, c]
return [2 ** 10, 2 ** 3 ** 2, (-2) ** 2, 7 % 3, -7 % 3, 5.5 % 2]
var i = 5; return [i++, ++i, i--, --i, -i, +"3", ~5, !0]
return [1 << 31, 1 << 32, -1 >> 1, -1 >>> 0, 5 & 3, 5 | 3, 5 ^ 3, 2 ** 32 | 0, 1e10 | 0]
var i = 8; i += 2; i -= 1; i *= 3; i /= 2; i %= 5; i **= 2; i <<= 1; i |= 1; return i
return [1 == "1", null == undefined, null == 0, NaN == NaN, "a" < "b", "10" < "9", 10 < "9", [1] == 1, {} == {}]
return [1 === 1.0, "a" === 'a', NaN !== NaN, null === undefined]
return [1 + "2", "3" * "4", 1 + null, 1 + undefined, [] + {}, [] + [], 1 + true, "5" - 2]
return [typeof 1, typeof "", typeof null, typeof undefined, typeof {}, typeof [], typeof (() => 1), typeof Symbol(), typeof 1n]
return ["a" in {a: 1}, 0 in [1], [] instanceof Array, [] instanceof Object, (() => 1) instanceof Function]
var o = {a: 1, b: 2}; delete o.a; return o
return void 0
return (1, 2, 3)
return `a${1 + 1}b${"c"}` + `line
two`
return String.raw`a\n${1}`
function t(s, ...v) { return s.raw.join("|") + s.join("|") + v } return t`x\ty${1}z${2}`
return "\x41\u0042\u{43}\101\0".length + '\'"\
q'
return [0x1f, 0b101, 0o17, 1_000, .5, 5., 1e3, 017]
return /[/\]]+/.source
return 4 / 2 / 1
var a = 4, g = 2; return a /2/ g
var a = 1
var b = a
++b
return [a, b]
var f = function () { return 1 }
;[1, 2].forEach(f)
return 5
return
5
var a = 1; if (a) { } else return 3; return 4
if (0) ; else if (1) return "e"
class A { constructor(x) { this.x = x } get y() { return this.x * 2 } set y(v) { this.x = v } static s() { return "s" } m() { return "m" + this.x } } var a = new A(2); a.y = 5; return [a.x, a.y, A.s(), a.m(), a]
class A { a = 1; b = this.a + 1; static c = 5; #p = 7; p() { return this.#p } #q() { return 8 } q() { return this.#q() } } var a = new A; return [a.a, a.b, A.c, a.p(), a.q(), Object.keys(a)]
class A { m() { return "A" } static t() { return "tA" } } class B extends A { m() { return super.m() + "B" } static t() { return super.t() + "B" } } return [new B().m(), B.t(), new B instanceof A]
class A { constructor() { this.n = new.target.name } } class B extends A { } return [new A().n, new B().n]
class A extends Array { sum() { return this.reduce((a, b) => a + b, 0) } } var a = A.from([1, 2, 3]); return [a.sum(), a.length, a instanceof A]
class E extends Error { constructor(m) { super(m); this.name = "E" } } try { throw new E("x") } catch (e) { return [e + "", e instanceof E, e instanceof Error] }
class A { } try { A() } catch (e) { return e.message }
class A { constructor() { } } class B extends A { constructor() { this.a = 1 } } try { new B } catch (e) { return e.message }
class A { static #n = 3; static g() { return A.#n } static { this.z = 9 } } return [A.g(), A.z]
class A { ["m" + 1]() { return 1 } static ["s"] = 2; 'quoted key'() { return 3 } 5() { return 4 } } var a = new A; return [a.m1(), A.s, a["quoted key"](), a[5]()]
return typeof class { }
var o = {get a() { return 5 }, set a(v) { this.b = v }, c() { return this.a }, ["d" + 1]: 6, 7: 8, async: 1, get: 2, static: 3}; o.a = 9; return [o.a, o.b, o.c(), o.d1, o[7], o.async, o.get, o.static]
var a = 1, b = 2; return {a, b, 'c d': 3, 4: 5}
var p = {x: 1, m() { return "p" }}, o = {__proto__: p, m() { return super.m() + "o" }}; return [o.x, o.m(), Object.keys(o)]
function A() { this.a = 1 } A.prototype.b = 2; var a = new A; return [a.a, a.b, a.hasOwnProperty("b"), a.constructor === A, a]
function A() { return {z: 1} } return new A
function A() { return 5 } return new A
function* g() { yield 1; var y = yield 2; yield y * 2; return 9 } var i = g(); return [i.next(), i.next(), i.next(5), i.next(), i.next()]
function* g() { yield* [1, 2]; yield* "ab"; var r = yield* h(); yield r } function* h() { yield 3; return 4 } return [...g()]
function* g() { try { yield 1; yield 2 } finally { yield 3 } } var i = g(); return [i.next(), i.return(7), i.next(), i.next()]
function* g() { try { yield 1 } catch (e) { yield e + 1 } } var i = g(); i.next(); return [i.throw(5), i.next()]
function* f() { var a = 0, b = 1; for (;;) { yield a; [a, b] = [b, a + b] } } var r = []; for (var v of f()) { if (v > 50) break; r.push(v) } return r
var o = {*[Symbol.iterator]() { yield 1; yield 2 }}; return [...o, Math.max(...o)]
var log = [], o = {[Symbol.iterator]() { return {next() { return {value: 1, done: false} }, return() { log.push("closed"); return {} }} }}; for (var v of o) break; var [a] = o; return log
var o = {i: 0, [Symbol.iterator]() { return this }, next() { return {done: this.i > 2, value: this.i++} }}; return Array.from(o)
return typeof (async function () { })()
return (async () => 1)() instanceof Promise
var r = 0; (async () => { r = await 5 })(); return r
var o = {valueOf() { return 42 }, toString() { return "s" }}; return [o + 1, `${o}`, o * 2, o == 42, o < 50]
var o = {[Symbol.toPrimitive](h) { return h }}; return [`${o}`, o + "", +o]
var o = {toString() { return {} }, valueOf() { return {} }}; return o + ""
return [..."ab"].entries().next()
with ({a: 1}) { return a }
"use strict"; return 010
debugger; return 1
return new.target === undefined
return ((a) => { return {a} })(1)
return (a => ({a}))(1)
return (() => { })()
var a = 1; { var a = 2; } return a
var x = 5; return x
let x = 5; return x
function f(a, a) { return a } return f(1, 2)
if (true) { function f() { return 1 } } return f()
return [,].length + [, , 1].length
return eval("1 + 1")
return eval("var a = 5; a * 2")
return Function("a", "b", "return a + b")(1, 2)
return new Function("return 7")()
return 1 <!-- 2
var let_ = 1, of = 2, get = 3, set = 4, async = 5, from = 6; return of + get + set + async + from
var \u0061b = 1; return ab
var ü = 1, $ = 2, _ = 3; return ü + $ + _
return ((a, b) => a + b).toString()
return (function  f ( a )  { return  a }).toString()
return (class  A { }).toString()
return function (a) { return a }
return x => x + 1
return Math.max
'''
OBJECTS = r'''
return Object.keys({b: 1, a: 2, 1: 3, 0: 4, "-1": 5, "01": 6})
return {b: 1, a: 2, 1: 3, 0: 4}
return Object.entries({a: 1, b: [2]})
return Object.values("ab")
return Object.assign({a: 1}, null, {b: 2}, "x", [9])
return Object.fromEntries([["a", 1], ["b", 2]])
return Object.fromEntries(new Map([["a", 1]]))
var o = Object.freeze({a: 1}); o.a = 2; o.b = 3; delete o.a; return [o, Object.isFrozen(o), Object.isSealed(o)]
"use strict"; var o = Object.freeze({a: 1}); try { o.a = 2 } catch (e) { return e.message }
"use strict"; var o = Object.freeze({a: 1}); try { o.b = 2 } catch (e) { return e.message }
"use strict"; var o = Object.freeze({a: 1}); try { delete o.a } catch (e) { return e.message }
var o = Object.seal({a: 1}); o.a = 2; o.b = 3; delete o.a; return o
var o = Object.preventExtensions({a: 1}); o.b = 2; delete o.a; return [o, Object.isExtensible(o)]
var o = {}; Object.defineProperty(o, "a", {value: 1}); o.a = 2; return [o.a, Object.keys(o), o]
var o = {}; Object.defineProperty(o, "a", {get() { return 7 }, enumerable: true, configurable: true}); return [o.a, o]
var o = Object.defineProperties({}, {a: {value: 1, enumerable: true}, b: {value: 2}}); return [Object.getOwnPropertyNames(o), Object.getOwnPropertyDescriptors(o)]
return Object.getOwnPropertyDescriptor({a: 1}, "a")
return Object.getOwnPropertyDescriptor({get a() { return 1 }}, "a").set === undefined
return Object.getOwnPropertyDescriptor([1, 2], "length")
return Object.getOwnPropertyNames([1, 2])
return Object.getOwnPropertyNames("ab")
return Object.getOwnPropertySymbols({[Symbol.iterator]: 1}).length
var o = Object.create({a: 1}, {b: {value: 2, enumerable: true}}); return [o.a, o.b, o]
return Object.getPrototypeOf(Object.create(null)) === null
return Object.setPrototypeOf({a: 1}, {b: 2}).b
return [Object.is(NaN, NaN), Object.is(0, -0), Object.is(1, 1)]
return Object.hasOwn({a: 1}, "a")
return Object.groupBy([1, 2, 3, 4], v => v % 2 ? "odd" : "even")
return Map.groupBy([1, 2, 3], v => v % 2).get(1)
return [({}).toString(), String([]), String([1, [2, 3], null]), String(null), String(() => 1), {}.toLocaleString()]
return [[], {}, 1, "", true, null, undefined, () => 1, new Date(0), /a/, new Error, new Map, Symbol(), 1n, Math, JSON].map(v => Object.prototype.toString.call(v))
return [({a: 1}).propertyIsEnumerable("a"), Array.prototype.isPrototypeOf([]), ({a: 5}).valueOf()]
var o = {a: 1}; o.__defineGetter__("b", () => 2); return [o.b, typeof o.__lookupGetter__("b")]
var o = {a: {b: 1}}, p = {...o}; p.a.b = 2; return o
var a = {}; a.self = a; return Object.keys(a)
var m = new Map([[1, "a"], ["1", "b"], [NaN, "c"], [{}, "d"]]); return [m.size, m.get(1), m.get("1"), m.get(NaN), m.get({}), m.has(1), m.delete(1), m.size]
var m = new Map; m.set("b", 1).set("a", 2); m.set("b", 3); return [[...m], [...m.keys()], [...m.values()], [...m.entries()]]
var m = new Map([[1, 1], [2, 2], [3, 3]]), r = []; m.forEach((v, k) => { r.push(k); m.delete(2) }); return r
var m = new Map([[0, "z"]]); return [m.get(-0), Object.is([...m.keys()][0], 0)]
var s = new Set([1, 2, 2, "1"]); s.add(3).add(1); return [s.size, [...s], s.has("1"), s.delete(1), s.size, [...s.entries()][0]]
return [new Set([1, 2, 3]).union(new Set([4])).size, [...new Set([1, 2, 3]).intersection(new Set([2, 3, 4]))], [...new Set([1, 2]).difference(new Set([2]))], new Set([1]).isSubsetOf(new Set([1, 2]))]
var k = {}, w = new WeakMap([[k, 1]]); return [w.get(k), w.has({}), w.delete(k), w.has(k)]
var w = new WeakSet; try { w.add(1) } catch (e) { return e.name }
return new Map([[1, 2]])
return new Set([1, 2])
return [Symbol("a").toString(), Symbol("a").description, Symbol.for("q") === Symbol.for("q"), Symbol.keyFor(Symbol.for("q")), Symbol() === Symbol()]
return Symbol() + ""
var s = Symbol("k"), o = {[s]: 1, a: 2}; return [o[s], Object.keys(o), JSON.stringify(o)]
return [Reflect.ownKeys({b: 1, a: 2}), Reflect.has({a: 1}, "a"), Reflect.get({a: 5}, "a"), Reflect.apply(Math.max, null, [1, 2])]
return new Proxy({}, {get: (t, k) => k}).abc
return [f.name, f.length, (() => 1).name, (class Q { }).name, f.call(null, 1), f.apply(null, [2]), f.bind(null, 3)()]; function f(a) { return a }
var f = (function (a, b, c) { return [this.v, a, b, c] }).bind({v: 1}, 2); return [f(3, 4), f.name, f.length]
return [new Boolean(false) ? 1 : 2, Boolean(""), Boolean("0"), Boolean([]), true + "", new Boolean(true).valueOf()]
return [new Number(5) + 1, typeof new Number(5), typeof Number("5"), new String("ab").length, typeof new String("a")]
return new Number(5)
return new String("abc")
return new Boolean(true)
return Object(5) == 5
'''
ARRAYS = r'''
return [3, 1, 2].sort()
return [10, 9, 1, undefined, "b", null, "a", , 5].sort()
return [3, 1, 2].sort((a, b) => b - a)
return [[2, "a"], [1, "b"], [2, "c"], [1, "d"]].sort((a, b) => a[0] - b[0])
return [1, 2, 3].map((v, i, a) => v * i + a.length)
return [1, , 3].map(v => v * 2)
return [1, 2, 3, 4].filter(v => v % 2)
return [1, 2, 3].reduce((a, b) => a + b) + [1, 2, 3].reduceRight((a, b) => a + "-" + b, "")
[].reduce((a, b) => a)
return [[1, 2, 3].some(v => v > 2), [1, 2, 3].every(v => v > 2), [].some(v => 1), [].every(v => 0)]
return [[1, 2, 3].find(v => v > 1), [1, 2, 3].findIndex(v => v > 1), [1, 2, 3].findLast(v => v < 3), [1, 2, 3].findLastIndex(v => v > 5)]
return [[1, NaN].includes(NaN), [1, NaN].indexOf(NaN), [1, 2, 1].lastIndexOf(1), [1, 2, 3].indexOf(1, 1), [1, 2, 3].includes(3, -1)]
var a = [1, 2, 3, 4, 5]; return [a.slice(1, 3), a.slice(-2), a.slice(), a.splice(1, 2, "x", "y", "z"), a]
var a = [1, 2, 3]; return [a.push(4, 5), a.pop(), a.shift(), a.unshift(0, 9), a]
return [1, 2].concat(3, [4, [5]], "x")
return [[1, [2, [3, [4]]]].flat(), [1, [2, [3, [4]]]].flat(Infinity), [1, 2].flatMap(v => [v, v * 2])]
return [[1, 2, 3].join("-"), [null, undefined, 1].join(), [[1, 2], [3]].join(";"), [].join()]
return [[1, 2, 3].reverse(), Array(3).fill(0), [1, 2, 3, 4].fill(9, 1, 3), [1, 2, 3, 4, 5].copyWithin(0, 3)]
return [[3, 1, 2].toSorted(), [1, 2, 3].toReversed(), [1, 2, 3].toSpliced(1, 1, 7, 8), [1, 2, 3].with(1, 9), [1, 2, 3].at(-1)]
return [Array.from("abc"), Array.from({length: 3}, (_, i) => i * i), Array.of(7, 8), Array.isArray([]), Array.isArray({length: 0})]
return [[...[1, 2].entries()], [...[1, 2].keys()], [...[1, 2].values()]]
var a = [1, 2, 3]; a.length = 1; a[3] = 4; return [a, a.length, 2 in a]
var a = []; a[5] = 1; a.foo = "x"; return [a.length, Object.keys(a), a]
var a = [1, 2, 3]; delete a[1]; return [a, a.length, Object.keys(a)]
new Array(-1)
return new Array(3).length + new Array(3, 4).length + new Array("3").length
var a = [1, 2, 3], r = []; a.forEach((v, i) => { r.push(v); if (i == 0) a.push(4) }); return r
var r = []; for (var v of [1, 2, 3]) { r.push(v); if (r.length < 6) r.push(0) } return r
return Array.prototype.map.call("abc", c => c + c)
return Array.prototype.slice.call({0: "a", 1: "b", length: 2})
return [1, 2, 3].toString() + [1, 2, 3].toLocaleString()
return [Array.contains([1, 2], 2), Array.unique([1, 1, 2]), Array.sum([1, 2, 3]), Array.avg([1, 2, 3]), Array.stdDev([1, 2, 3]), Array.sum([])]
return Array.tojson([1, {a: 2}])
return [1, 2, 3].groupBy
return [1, 2, 3] + ""
return [["b", 2], ["a", 1]].sort().map(String)
var a = [5, 1, 4]; a.sort(function (x, y) { return x < y }); return a
return Array.from(new Map([[1, 2]]))
return Array.apply(null, Array(3)).map((_, i) => i)
return Array.from({length: 200}, (_, i) => (i * 7919) % 211).sort((a, b) => a - b).slice(0, 5)
return [1, 2, 3].lastIndexOf(3, -2)
'''
STRINGS = r'''
return ["abc".charAt(1), "abc".charCodeAt(1), "abc"[1], "abc".at(-1), "😀".codePointAt(0), "😀".charCodeAt(1), "😀".length, "abc"[9], "abc".charCodeAt(9)]
return ["abc".slice(-2), "abc".slice(1, -1), "abc".substring(2, 0), "abc".substr(-2, 1), "abc".substr(1)]
return ["abcabc".indexOf("c", 3), "abcabc".lastIndexOf("a"), "abc".includes("bc"), "abc".startsWith("b", 1), "abc".endsWith("b", 2), "abc".indexOf(""), "abc".search(/c/)]
return ["aBcÉß".toUpperCase(), "ABCÉİ".toLowerCase(), "  a b ".trim() + "|", "  a ".trimStart() + "|", " a ".trimEnd() + "|"]
return ["a,b,c".split(","), "a,b,c".split(",", 2), "abc".split(""), "abc".split(), "".split(""), "".split(","), "a1b2c".split(/\d/), "a1b2c".split(/(\d)/)]
return ["5".padStart(3, "0"), "abc".padEnd(6, "12"), "ab".repeat(3), "a".concat(1, null), "abc".padStart(2)]
"a".repeat(-1)
return ["aaa".replace("a", "b"), "aaa".replaceAll("a", "b"), "aaa".replace(/a/g, "b"), "abc".replace("b", (m, i, s) => m + i + s), "abc".replace("b", "[$&$`$'$$]")]
return ["john smith".replace(/(\w+)\s(\w+)/, "$2, $1"), "2020-01-02".replace(/(?<y>\d+)-(?<m>\d+)/, "$<m>/$<y>"), "aaa".replace(/a/g, (m, i) => i)]
"aaa".replaceAll(/a/, "b")
return ["a1b22".match(/\d+/g), "a1b22".match(/\d+/).index, "abc".match(/z/), "a1b22".match(/([a-z])(\d+)/).slice(), "abc".match("b").index]
return [..."a1b22".matchAll(/([a-z])(\d+)/g)].map(m => [m[0], m[1], m[2], m.index])
return ["a" < "B", "a".localeCompare("b"), "b".localeCompare("a"), "a".localeCompare("a"), "é" < "z"]
return [String.fromCharCode(72, 105), String.fromCodePoint(128512), "\ud83d\ude00", "é".normalize("NFD").length]
return ["ab".link("x"), "a".bold(), "a".big, "<a>".anchor("q")].map(String)
return encodeURIComponent("a b&c/é😀") + encodeURI("a b&c/é") + decodeURIComponent("%C3%A9%20") + decodeURI("%2F%20")
decodeURIComponent("%zz")
return escape("a b+é😀") + unescape("%u00e9%20")
return ["abc".isWellFormed(), "\ud800".isWellFormed(), "\ud800x".toWellFormed()]
return "\ud800"
return "a\0b"
return ["  x".ltrim(), "x  ".rtrim() + "|", "5".pad(3, false, "0"), "5".pad(3, true, "0"), (5).zeroPad(3)]
return "abc" + 1 + 2 + (1 + 2)
return ["b", "a"] < ["b", "b"]
return "x".constructor === String && "x".foo
var s = "abc"; s[0] = "z"; s.q = 1; return [s, s.q]
return ["abc".hasOwnProperty("length"), 1 in Object("ab"), Object.keys("ab")]
return "aé😀".split("").length + [..."aé😀"].length
return ["ABC".toLowerCase() == "abc", "a-b_c d".split(/[-_ ]/), "tEST".charAt(0).toUpperCase() + "tEST".slice(1).toLowerCase()]
return ["1,2;3".split(/[,;]/).map(Number), "x".codePointAt(5), "abc".indexOf("c", -5), "abc".lastIndexOf("c", -5)]
return "\t\n\v\f\r\u00a0\ufeffx\u2003".trim()
'''
REGEX = r'''
return [/a/.test("cat"), /^a/.test("cat"), /A/i.test("cat"), /^b/m.test("a\nb"), /a.b/.test("a\nb"), /a.b/s.test("a\nb")]
return /(\d+)-(\d+)?/.exec("a12-").slice()
var m = /(?<y>\d{4})-(?<m>\d\d)/.exec("on 2020-05"); return [m.index, m.input, m.groups.y, m.groups.m, m.length]
var r = /o/g, s = "foo boo", a = []; while (m = r.exec(s)) a.push(m.index, r.lastIndex); var m; return a
var r = /a/y; return [r.test("ba"), r.lastIndex, (r.lastIndex = 1, r.test("ba")), r.lastIndex]
return [/a/gi.flags, /a/g.global, /a/.ignoreCase, /a\/b/.source, String(/a\/b/g), new RegExp("a/b").source, new RegExp("").source, RegExp("a", "i").flags]
return [new RegExp(/a/g).flags, new RegExp(/a/g, "i").flags, new RegExp("\\d+").test("12"), new RegExp("[").source]
new RegExp("(")
new RegExp("a", "zz")
return ["aBC".replace(/b/i, "x"), /[^a-c]/.exec("abcd")[0], /[\w.]+@\w+/.exec("mail me@x.org")[0], /\bfoo\b/.test("a foo b"), /\Bo/.exec("foo").index]
return [/(a)|(b)/.exec("b").slice(), /(?:a|ab)(?:c|bcd)(d*)/.exec("abcd").slice(), /a{2,3}/.exec("aaaa")[0], /a+?/.exec("aaa")[0], /(a*)*/.exec("b").slice()]
return [/(?=a)./.exec("ba")[0], /b(?!a)/.exec("bab").index, /(?<=\$)\d+/.exec("a$42")[0], /(?<!\$)\b\d+/.exec("$42 17")[0]]
return [/(.)\1/.exec("hello")[0], /(?<q>['"]).*?\k<q>/.exec("say 'x' now")[0], /\u0041/.test("A"), /\x41/.test("A"), /\cJ/.test("\n"), /\0/.test("\0")]
return [/^\p{L}+$/u.test("héé"), /\p{Lu}/u.exec("abC")[0], /^.$/u.test("😀"), /^.$/.test("😀"), /\u{1F600}/u.test("😀")]
return [/[a-z]/i.test("K"), /[\d-x]/.test("-"), /[\s\S]/.test("\n"), /\s/.test("\u00a0"), /\w/.test("é"), /[]/.test("a"), /[^]/.test("\n")]
return ["aXbXc".split(/x/i), "abc".replace(/(?:)/g, "-"), "abc".split(/(?:)/)]
return "x".replace(/x/, "$1$0$$")
return "abcdefghijkl".replace(/(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)(k)/, "$11$10$1")
return /a/ == /a/
return /a|b/g
return [/a/i, new RegExp("x\ny", "m")]
return /^(?:(?:25[0-5]|2[0-4]\d|1?\d?\d)(?:\.(?!$)|$)){4}$/.test("192.168.1.255")
return "The Quick  brown".split(/\s+/).map(w => w[0].toUpperCase()).join("")
return "aaa".lastIndexOf("a", 1) + "aaa".search("b")
return RegExp.prototype.toString.call(/x/y)
return /(z)((a+)?(b+)?(c))*/.exec("zaacbbbcac").slice()
'''
NUMBERS = r'''
return [0.1 + 0.2, 1 / 3, 1e21, 1e-7, 123456789012345680000, 5e-324, 1.7976931348623157e308, 100, -0, 1e100].map(String)
return [(255).toString(16), (255).toString(2), (0.5).toString(2), (0.1).toString(3), (-255).toString(36), (1e21).toString(7), (3.14).toString(8)]
return [(1.005).toFixed(2), (2.5).toFixed(0), (1.45).toFixed(1), (1e21).toFixed(2), (-1.5).toFixed(0), (0).toFixed(2), (0.000001).toFixed(7), (123.456).toFixed(1), (1.23e-10).toFixed(2)]
return [(123.456).toPrecision(4), (0.00001).toPrecision(1), (1234.5).toPrecision(2), (1e21).toPrecision(3), (0).toPrecision(3), (123).toPrecision(30)]
return [(1234.5).toExponential(), (1234.5).toExponential(2), (0).toExponential(), (0.00015).toExponential(1), (-1.5e-9).toExponential(3)]
(1).toFixed(101)
(10).toString(1)
return [Number(""), Number(" 12 "), Number("0x1F"), Number("0b11"), Number("0o7"), Number("1e3"), Number("abc"), Number("1_0"), Number(null), Number(undefined), Number(true), Number([5]), Number("Infinity"), Number("-"), Number(new Date(5))].map(String)
return [parseInt("12px"), parseInt("0x1f"), parseInt("z", 36), parseInt("12", 2), parseInt(""), parseInt("-0"), parseInt("1e3"), parseInt(null, 36), parseInt("9".repeat(30)), parseInt("  7")].map(String)
return [parseFloat("3.14abc"), parseFloat(".5"), parseFloat("-.5e-2x"), parseFloat("abc"), parseFloat("Infinityx"), parseFloat("1e1000"), parseFloat("1.2.3")].map(String)
return [Number.isInteger(5.0), Number.isInteger(5.5), Number.isSafeInteger(2 ** 53), Number.isNaN("a"), isNaN("a"), isFinite("5"), Number.isFinite("5"), Number.EPSILON, Number.MAX_SAFE_INTEGER, Number.MIN_VALUE]
return [Math.round(2.5), Math.round(-2.5), Math.round(0.49999999999999994), Math.floor(-1.5), Math.ceil(-1.5), Math.trunc(-1.5), Math.sign(-3), Math.abs(-3)]
return [Math.max(), Math.min(), Math.max(1, NaN), Math.max(1, "5"), Math.min(0, -0), Math.hypot(3, 4), Math.cbrt(27), Math.sqrt(2), Math.pow(2, 0.5)]
return [Math.sin(1), Math.cos(1), Math.tan(1), Math.asin(1), Math.acos(0.5), Math.atan(1), Math.atan2(1, 2), Math.exp(1), Math.log(10), Math.log2(8), Math.log10(1000), Math.log1p(1e-5), Math.expm1(1e-5)].map(v => +v.toFixed(12))
return [Math.fround(5.05), Math.clz32(1), Math.imul(0xffffffff, 5), Math.PI, Math.E, Math.sinh(1).toFixed(10), Math.LN2]
var r = Math.random(); return r >= 0 && r < 1
return [1 / 0, -1 / 0, 0 / 0, 1 / -0, 5 % 0].map(String)
return [0.1 * 3, 0.7 + 0.1, 1.1 * 1.1, 4.35 * 100, 1.15.toFixed(1), 9007199254740993, 2 ** 53 + 1]
return [10n ** 20n + 1n, 7n / 2n, -7n % 3n, 5n > 4, 2n == 2, typeof 1n, BigInt("0xff"), BigInt.asIntN(8, 255n), 1n << 70n, -5n >> 1n].map(String)
return 1n + 1
BigInt(1.5)
return Number(5n) + parseInt("5n")
return 5
return 5.5
return -0
return NaN
return [1, 1.5, 2 ** 31, 2 ** 53, -0]
return {a: 1, b: x.i, c: x.i + 0, d: x.l}
return (25).toString(36) + Number.parseFloat("1.50") + (1000000000000000128).toString() + (1000000000000000128).toFixed(0)
return (1e3).toLocaleString() + (1234567.891).toLocaleString()
return (0.15).toPercentStr()
return 0.1.toFixed(20) + (1.255).toFixed(2) + (10.235).toFixed(2)
'''
DATES = r'''
return new Date(0)
return [new Date(2020, 0, 31, 5, 6, 7, 8).toISOString(), new Date(2020, 12).toISOString(), new Date(99, 0).getFullYear(), new Date(2020, 1, 30).getDate(), Date.UTC(2020, 1)]
return ["2020-01-02", "2020-01-02T03:04", "2020-01-02T03:04:05.678Z", "2020-01-02T03:04:05+02:00", "Jan 2, 2020", "2 Jan 2020 10:00 GMT+0200", "2020/1/2", "x", "Thu, 02 Jan 2020 00:00:00 GMT", "2020-01-02 03:04", "2020", "+002020-01-01T00:00:00Z", "2020-13-01", "12/25/1995", "Dec 25, 1995 13:30", "2020-01-02T25:00"].map(s => String(Date.parse(s)))
var d = new Date(1577934245678); return [d.getFullYear(), d.getMonth(), d.getDate(), d.getDay(), d.getHours(), d.getMinutes(), d.getSeconds(), d.getMilliseconds(), d.getTime(), d.getTimezoneOffset(), d.getYear()]
var d = new Date(1577934245678); return [d.toString(), d.toDateString(), d.toTimeString(), d.toUTCString(), d.toISOString(), d.toJSON(), d.toLocaleString(), d.toLocaleDateString(), d.toLocaleTimeString()]
var d = new Date(0); d.setFullYear(2021, 5, 6); d.setHours(25, 61); d.setMilliseconds(-1); return [d, d.setDate(0), d.setMonth(13), d.setTime(5), d.setUTCSeconds(90)]
return [new Date(5) - new Date(3), new Date(5) + 1, new Date(5) < new Date(6), new Date(5) == 5, +new Date(7), typeof (new Date - 0)]
return new Date(NaN)
return [new Date(NaN).getTime(), String(new Date(NaN)), new Date(NaN).toJSON()].map(String)
new Date(NaN).toISOString()
return new Date(new Date(5)).getTime()
return new Date("2020-01-02T03:04:05Z")
return new Date(8.64e15 + 1).getTime()
return new Date(-1).toISOString() + new Date(-62198755200000).toISOString() + new Date(253402300800000).toISOString()
return typeof Date.now() + typeof Date()
return new Date(1e12).valueOf()
return new Date(2024, 1, 29).toISOString().slice(0, 10)
return [ISODate("2020-01-02"), ISODate("2020-01-02T03:04:05Z"), ISODate("20200102T0304+01:00"), ISODate("2020-01-02 03:04:05.678")]
return ISODate("2020-01-02").tojson()
return Date.prototype.getTime.call({})
return x.dt.getHours() + x.dt.toISOString()
return Math.floor((new Date("2020-03-01") - new Date("2020-02-01")) / 864e5)
'''
JSON_ = r'''
return JSON.stringify({a: [1, undefined, () => 1], b: undefined, c: NaN, d: new Date(0), e: "\u2028\ud800\n\"", f: null, g: true, h: Infinity})
return [JSON.stringify("a"), JSON.stringify(1), JSON.stringify(null), JSON.stringify(undefined) === undefined, JSON.stringify([]), JSON.stringify({}), JSON.stringify([[]], null, 2)]
return JSON.stringify({a: 1, b: [1, {c: 2}]}, null, 2)
return JSON.stringify({a: 1, b: [1]}, null, "--")
return JSON.stringify({a: 1, b: 2, c: {a: 3, d: 4}}, ["a", "c"])
return JSON.stringify({a: 1, b: "x"}, (k, v) => typeof v == "number" ? v + 1 : v)
return JSON.stringify({toJSON() { return {z: 1} }})
var a = {}; a.a = a; JSON.stringify(a)
JSON.stringify(1n)
return JSON.stringify(new Map([[1, 2]])) + JSON.stringify(Object(5)) + JSON.stringify(new String("q"))
return JSON.parse('{"a": [1, 2.5e3, -0, "x\\u0041\\n", true, null], "b": {}}')
return JSON.parse('{"a": 1, "a": 2, "__proto__": 3}').a
return JSON.parse('[1, 2, 3]', (k, v) => k === "1" ? undefined : v)
JSON.parse("{a: 1}")
JSON.parse("")
JSON.parse("[1,]")
JSON.parse('{"a": 1} x')
JSON.parse("nul")
return JSON.parse(" 5 ")
return JSON.parse(JSON.stringify(x.doc))
return JSON.stringify(x)
return tojson(x)
return tojsononeline(x.doc)
return tojson({a: [1, {b: "x"}], c: new Date(0), d: null, e: undefined, f: /x/g, g: () => 1})
return tojson([]) + tojson({}) + tojson([[]]) + tojson("a\"b") + tojson(1.5) + tojson(null) + tojson(undefined) + tojson(true)
return tojson({aaaaaaaaaaaaaaaaaaaaaaaaaaa: 1, bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb: 2, ccccccccccccccccccccccccccccc: [1, 2]})
return tojson([1, 2], "", false) + tojson({a: 1, b: {c: 2}}, "", false) + tojson({a: 1}, " ", true)
return tojson(new Map([[1, 2]])) + tojson(new Set([1, 2])) + tojson(new Error("x"))
return tojson({a: NumberLong("5000000000"), b: NumberDecimal("1.5"), c: MinKey, d: NumberInt(3), e: ObjectId("5f5b5c5d5e5f606162636465"), f: Timestamp(1, 2), g: BinData(0, "YWJj"), h: UUID("00112233-4455-6677-8899-aabbccddeeff")})
'''
TYPES = r'''
return x
return [x.i, x.l, x.big, x.f, x.s, x.n, x.b]
return Object.keys(x).map(k => k + ":" + typeof x[k])
return Object.keys(x).map(k => k + ":" + String(x[k]))
return Object.keys(x).map(k => k + ":" + tojson(x[k]))
return Object.keys(x).map(k => k + ":" + JSON.stringify(x[k]))
return Object.keys(x).map(k => k + ":" + Object.prototype.toString.call(x[k]))
return Object.keys(x).map(k => k + ":" + (x[k] == 5) + (x[k] == 7) + !!x[k])
return Object.keys(x.doc)
return {...x.doc, z: 1}
x.i = 9; x.new_ = 1; delete x.f; x.doc.a = 7; x.arr.push(5); return {i: x.i, n: x.new_, f: x.f, d: x.doc, a: x.arr}
x.i = 6; return x.i
x.doc.b.c = 5; x.doc[1] = 9; return x
return [x.arr.length, x.arr[2][0], x.arr[3].q, x.arr.map(v => typeof v), x.arr.indexOf("2")]
return x.arr
return x.doc
return [x.missing, x.missing?.y]
return x.missing.y
return x.doc.missing.y.z
return "i" in x && !("zz" in x) && x.hasOwnProperty("doc")
var n = 0; for (var k in x) n++; return n
return Object.entries(x.doc)
return [x.l + 1, x.l * 2, x.l == 7, x.l === 7, x.big + 0, x.l.toNumber(), x.l.toString(), -x.l]
return [NumberLong(5), NumberLong("9223372036854775807"), NumberLong(-1), NumberLong(1.9), NumberLong()]
return [NumberLong(5) / 2, NumberLong(3) * NumberLong(4), NumberLong(5) + 1, NumberLong(5) == NumberLong(5), NumberLong(5) < 6]
return [NumberLong(5).top, NumberLong(5).bottom, NumberLong(5).floatApprox, NumberLong("9007199254740993").exactValueString]
return [NumberLong(5).compare(NumberLong(6)), NumberLong(5) instanceof NumberLong, typeof NumberLong(5), NumberLong(5) + ""]
NumberLong("x")
NumberLong("9223372036854775808")
NumberLong(1, 2, 3, 4)
return [NumberInt(5), NumberInt("7"), NumberInt(3.9), NumberInt(2 ** 31), NumberInt()]
return NumberInt(5) + NumberInt(6)
return [NumberDecimal("1.50"), NumberDecimal(2), NumberDecimal("NaN"), NumberDecimal("1E+5"), NumberDecimal("-0")]
return [NumberDecimal("1.5").toString(), NumberDecimal("1.5") + 1, x.dec + "", typeof x.dec]
NumberDecimal("abc")
return [ObjectId("5f5b5c5d5e5f606162636465"), x.oid.str, x.oid.getTimestamp(), x.oid.valueOf(), x.oid + "", x.oid.toString(), x.oid.equals(ObjectId("5f5b5c5d5e5f606162636465")), x.oid == ObjectId("5f5b5c5d5e5f606162636465")]
return ObjectId().str.length
ObjectId("xyz")
ObjectId(5)
return ObjectId.fromDate(new Date(1600000000000))
return [BinData(0, "YWJj"), BinData(4, "ABEiM0RVZneImaq7zN3u/w=="), UUID("00112233-4455-6677-8899-aabbccddeeff"), HexData(0, "616263"), MD5("00112233445566778899aabbccddeeff")]
return [x.bin.subtype(), x.bin.length(), x.bin.hex(), x.bin.base64(), x.bin + "", x.uuid.hex(), x.uuid + ""]
BinData(0, "!!")
BinData(300, "YWJj")
UUID("xyz")
return UUID().toString().length
return [x.ts.t, x.ts.i, x.ts.getTime(), x.ts.getInc(), x.ts + "", Timestamp(1, 2), Timestamp()]
Timestamp(-1, 2)
return [x.re.source, x.re.flags, x.re.test("xA/B"), x.re]
return [MinKey, MaxKey, MinKey(), typeof MinKey, x.min + "", tojson(x.max)]
return [DBRef("a", 1), DBRef("a", 1, "db"), x.ref.$ref, x.ref.$id, x.ref.getCollection(), x.ref + ""]
DBRef("a")
return [Code("return 1"), typeof x.code, x.code(), x.code + ""]
return Object.keys(Code("x", {a: 1}))
return [x.uuid.toString(), tojson(x.uuid), x.bin.toString()]
return [bsonWoCompare({a: 1}, {a: 2}), bsonWoCompare({a: 1}, {a: 1}), bsonBinaryEqual({a: 1}, {a: 1}), Object.bsonsize({a: 1})]
return [hex_md5("abc"), isString("a"), isNumber(1), isObject({}), isObject("a")]
print("x"); return 1
printjson({a: 1}); return 1
return [typeof db, typeof assert, typeof sleep, typeof print, typeof version, typeof tojson, typeof console, typeof setTimeout, typeof load, typeof Mongo, typeof emit, typeof obj, typeof doassert, typeof gc]
return [typeof Uint8Array, typeof Proxy, typeof Reflect, typeof Intl, typeof WeakRef, typeof Atomics, typeof globalThis, typeof Promise, typeof structuredClone, typeof queueMicrotask]
assert(false, "no")
assert(true); return 1
assert.eq(1, 2)
return {a: {}, b: [], c: [[]], d: [{}]}
return {"a.b": 1, "$c": 2, "": 3}
return {_id: 5, "é": 1}
return {"a\0b": 1}
return Symbol("a")
return 5n
return {a: Symbol("a")}
var a = {}; a.a = a; return a
return new Error("x")
return Object.create({a: 1})
return globalThis === this
return this
return arguments.length
return [1, [2, [3, {a: [4]}]]]
return new Date("nope")
return Array(3)
'''
ERRORS = r'''
null.x
undefined.x
x.y.z
x.nope()
x.i()
x.doc.a.b.c()
(void 0)()
null()
var a = {}; a.b.c = 1
var a = {b: {}}; a.b.c()
var a; a.b
var a; a[0]
var f = 5; f()
new (() => 1)
new 5
new x.nope
[].x.y
"a".foo()
[1, 2].nope()
let [a] = null
let [a] = 5
let {a} = null
let {a} = undefined
for (var a of 5) ;
for (var a of {}) ;
[...5]
Math.max(...5)
new Map([1])
new Map(5)
throw 1
throw "text"
throw null
throw undefined
throw {a: 1}
throw [1, 2]
throw new Error("boom")
throw new TypeError("t")
throw Error()
throw new Error("a\nb")
throw function () { }
throw Symbol("a")
throw NumberLong(5)
throw ObjectId("5f5b5c5d5e5f606162636465")
throw new Date(0)
var e = new Error("a"); e.name = "Q"; throw e
var e = new Error("a"); e.code = 7; throw e
function f() { g() } function g() { throw new Error("deep") } f()
[1].forEach(function each(v) { throw new Error("in " + v) })
[1].map(v => v.a.b)
var o = {m() { throw new Error("m") }}; o.m()
class A { constructor() { throw new Error("c") } } new A
"a" in "b"
1 instanceof 5
({}) instanceof (() => 1)
Object.defineProperty(1, "a", {})
Object.setPrototypeOf({}, 5)
new Proxy({}, null)
[].reduce(() => 1)
"a".localeCompare.call(null)
new Array(-5)
"abc".repeat(1 / 0)
(5).toFixed(200)
Symbol() + 1
new Symbol
Object.fromEntries([1])
JSON.parse("{")
eval("1 +")
new Function("}")
x.arr.foo.bar
x.s.foo.bar
return x.arr[9].q
return a.b.c
return {a: 1}.b.c
return (function f() { return f() })()
return [e1(), 1]
try { null.x } catch (e) { return [e.name, e.message, e instanceof TypeError, e.constructor.name, Object.keys(e)] }
try { throw new RangeError("r") } catch (e) { return [e.toString(), e.message, e.stack] }
try { nope } catch (e) { return [e + "", typeof e.stack, e.lineNumber, e.columnNumber] }
return new Error("a", {cause: 5}).cause
return new AggregateError([1, 2], "m").errors
return [Error("a") instanceof Error, Error.prototype.name, TypeError.prototype.name, Object.getPrototypeOf(TypeError) === Error]
'''
WHERE = r'''
this.qty > 5
this.qty > 5;
obj.qty > 5
this.qty > 5 && this.price < 20
return this.qty > 5
return obj.qty == this._id
function(){return this.qty > 5}
function() { return obj.qty > 5; };
function f(){return this.qty > 5}
() => obj.qty > 5
() => this.qty > 5
(function(){return this.qty > 5})
true
false
1
0
"a"
""
null
undefined
NaN
[]
{}
({})
{a: 1}
this
obj
this.nope
this.tags.length > 1
this.tags.includes("t1")
this.tags.indexOf("t2") >= 0
this.k == "a"
/^[ab]$/.test(this.k)
this.at > new Date("2024-01-02T10:00:00Z")
this.at.getHours() > 12
var a = this.qty; return a == 3
var a = this.qty; a == 3
var a = this.qty
if (this.qty == 3) return true; else return false
if (this.qty == 3) { return true }
for (var i in this) if (i == "qty") return true; return false
let q = 3; return this.qty == q
const {qty} = this; return qty == 2
Object.keys(this).length == 6
this.x.y
throw "a"
throw new Error("bad")
nope()
nope
this.qty >
(
{
}
function(){
function(
return
;
 
//comment
/* c */ this.qty == 1 // x
this.qty == 1 /* c */
"use strict"; this.qty == 1
this.qty = 100; return this.qty == 100
this.qty++; return this.qty > 5
total = (typeof total == "undefined" ? 0 : total) + 1; return total <= 3
this.price * 2 == this._id * 3
Math.floor(this.price) % 2 == 0
this["qty"] === 4
this.qty === 4 || this.qty === "4"
this.tags && this.tags[0] == "t0"
!this.tags.length
this.k in {a: 1}
delete this.qty; return this.qty === undefined
eval("this.qty == 1")
async function(){return false}
function*(){return false}
class A{}
5; 6
var f = function(){return true}; f()
function a(){return true} function b(){return false}
function a(){return false}; a()
this.qty == 1, true
x => true
x => x
function(x){return x === undefined}
function(x){return arguments.length == 0}
this.constructor.name == "Object"
tojson(this).length > 100
JSON.stringify(this).length > 120
new Date() > this.at
isNaN(this.price)
this._id % 2 ? true : 0
'''
def lines(text): return [t for t in text.strip('\n').split('\n')]
def grouped(text):
    """One case a line; a line that ends inside of a template, a text or a statement goes on in the next one."""
    out, cur = [], ''
    for t in text.strip('\n').split('\n'):
        cur = cur + '\n' + t if cur else t
        if cur.count('`') % 2 or cur.endswith('\\') or cur in ('var a = 1', 'var a = 1\nvar b = a', 'var a = 1\nvar b = a\n++b', 'return', 'var f = function () { return 1 }', 'var f = function () { return 1 }\n;[1, 2].forEach(f)') and cur != 'return\n5':
            continue
        out.append(cur)
        cur = ''
    return out

def order_of_batches(db):
    """Global variables last as long as a batch."""
    f = fn('function(){n = (typeof n == "undefined" ? 0 : n) + 1; return n}', [])
    c = db.q.aggregate([{'$sort': {'_id': 1}}, {'$project': {'r': f}}], batchSize=5)
    return [d['r'] for d in c][:5]
def two_functions_share(db):
    f = lambda b: fn('function(){' + b + '}', [])
    return list(db.q.aggregate([{'$limit': 3}, {'$project': {'a': f('zz = (typeof zz == "undefined" ? 0 : zz) + 1; return zz'), 'b': f('return zz * 10')}}]))
def fresh_command(db):
    db.command({'aggregate': 't', 'pipeline': [{'$project': {'r': fn('function(){leak = 1; Object.leak = 2}', [])}}], 'cursor': {}})
    return list(db.t.aggregate([{'$project': {'r': fn('function(){return typeof leak + typeof Object.leak}', [])}}]))
def limited(cmd):
    def f(db): return db.command(cmd)
    return f
def writes(db):
    r = [db.q.update_many({'$where': 'this.qty == 1'}, {'$set': {'z': 1}}).raw_result['n'], db.q.update_many({'z': 1}, [{'$set': {'y': fn('function(p){return p + 1}', ['$price'])}}]).raw_result['n'],
         db.q.delete_many({'$where': 'this.qty == 2'}).raw_result['n'], db.q.find_one_and_update({'$where': 'this.qty == 3'}, {'$set': {'w': 1}}, sort=[('_id', 1)])]
    return r + list(db.q.find({'$or': [{'z': 1}, {'w': 1}]}).sort('_id', 1))
def upsert(db): return [db.q.update_one({'_id': 99, '$where': 'false'}, {'$set': {'z': 1}}, upsert=True).raw_result['n'], db.q.find_one({'_id': 99})]

J = 'function(){return 1}'
CASES = [js(t) for part in (LANGUAGE, OBJECTS, ARRAYS, STRINGS, REGEX, NUMBERS, DATES, JSON_, TYPES, ERRORS) for t in grouped(part)]
CASES += [where(t) for t in lines(WHERE)]
CASES += [where('return ' + t, 'odd') for t in ('this.a', 'this.a > 0', 'this.a == 1', 'this.a == null', 'typeof this.a == "object"', '"a" in this', 'this.a && this.a.b', 'this.a.b', 'this.a == 9', 'this.a === 9', 'this.a[0] == 1', '!this.a')]
CASES += [
    # each value on its own, there and back
    *[js(b, '$' + k) for k in DATA['t'][0] for b in ('return x', 'return [typeof x, String(x), tojson(x), JSON.stringify(x)]', 'return [x + 1, x * 2, x == 5, x > 1, !x]', 'return {v: x}')],
    js('return typeof x', '$nope'), js('return arguments.length', 1, 2, 3), js('return x', {'$add': [1, 2]}), js('return x', ['$i', {'$literal': '$i'}]), js('return x', {'a': '$i', 'b': {'c': '$s'}}),
    # rules of $function
    X({'$function': 1}), X({'$function': {}}), X({'$function': {'body': J}}), X({'$function': {'body': J, 'args': []}}), X({'$function': {'args': [], 'lang': 'js'}}), X({'$function': {'body': J, 'lang': 'js'}}),
    X({'$function': {'body': J, 'args': [], 'lang': 'x'}}), X({'$function': {'body': J, 'args': [], 'lang': 1}}), X(fn(1, [])), X(fn('$s', [])), X(fn({'$concat': ['a', 'b']}, [])), X(fn(J, '$i')), X(fn(J, 5)),
    X(fn('function(a){return a}', {'$concatArrays': [[7]]})), X(fn('function(a){return a}', '$arr')), X(fn(J, [], zz=1)), X(fn(Code(J), [])), X(fn('return 1', [])), X(fn('1+1', [])), X(fn('', [])), X(fn('function(', [])),
    X(fn('function(){', [])), X(fn('function(){return 1+}', [])), X(fn('() => 5', [])), X(fn('x => x + 1', [1])), X(fn('function(){return this}', [])), X(fn('function(){return obj}', [])), X(fn('class A{}', [])), X(fn('5', [])),
    X(fn('function(){return 1};;', [])), X(fn('async function(){return 1}', [])), X(fn('function*(){yield 1}', [])), X(fn('function a(){return 1} function b(){return 2}', [])), X(fn('var a = 5; return a', [])),
    X({'$add': [1, fn(J, [])]}), X({'$map': {'input': [1, 2, 3], 'in': fn('function(a){return a * 2}', ['$$this'])}}), X({'$cond': [fn('function(){return true}', []), 'y', 'n']}),
    # where it can stand
    ('q', [{'$group': {'_id': fn('function(a){return a % 2}', ['$qty']), 'n': {'$sum': fn('function(p){return p * 2}', ['$price'])}}}, {'$sort': {'_id': 1}}]),
    ('q', [{'$match': {'$expr': fn('function(a){return a == 3}', ['$qty'])}}, {'$sort': {'_id': 1}}]), ('q', [{'$set': {'a': fn('function(a){return a + 1}', ['$qty'])}}, {'$match': {'a': 3}}, {'$sort': {'_id': 1}}]),
    ('q', [{'$replaceRoot': {'newRoot': fn('function(a){return {a: a}}', ['$_id'])}}, {'$sort': {'a': 1}}]), ('q', [{'$replaceRoot': {'newRoot': fn('function(a){return a}', ['$_id'])}}]),
    ('q', [{'$limit': 1}, {'$lookup': {'from': 't', 'let': {'z': '$_id'}, 'as': 'r', 'pipeline': [{'$project': {'v': fn('function(a, b){return [a, b]}', ['$$z', '$i'])}}]}}]),
    find('q', {'$expr': fn('function(a){return a == 3}', ['$qty'])}), find('t', {}, projection={'r': fn('function(a){return a + 1}', ['$i'])}),
    # $where with other conditions and where it is refused
    find('q', {'qty': {'$gt': 2}, '$where': 'this.price < 10'}), find('q', {'$or': [{'$where': 'this.qty == 1'}, {'qty': 2}]}), find('q', {'$nor': [{'$where': 'this.qty > 1'}]}), find('q', {'$and': [{'$where': 'this.qty > 1'}, {'$where': 'this.qty < 3'}]}),
    find('q', {'$where': Code('this.qty == 1')}), find('q', {'$where': 5}), find('q', {'$where': None}), find('q', {'$where': {}}), find('q', {'$where': ['true']}), find('q', {'$where': ''}), find('q', {'$where': Code('')}),
    find('q', {'qty': {'$where': 'true'}}), find('q', {'qty': {'$not': {'$where': 'true'}}}), find('q', {'tags': {'$elemMatch': {'$where': 'true'}}}), find('q', {'tags': {'$elemMatch': {'$or': [{'$where': 'true'}]}}}), find('q', {'tags': {'$elemMatch': {'x': {'$where': 'true'}}}}),
    find('nope', {'$where': '{'}), find('nope', {'$where': 'return x.y.z'}), ('nope', [{'$project': {'r': fn('{{{', [])}}]),
    ('q', [{'$match': {'$where': 'true'}}]), ('q', [{'$match': {'qty': {'$where': 'true'}}}]), ('q', [{'$limit': 1}, {'$match': {'$where': 'true'}}]), ('q', [{'$lookup': {'from': 't', 'as': 'r', 'pipeline': [{'$match': {'$where': 'true'}}]}}]),
    ('q', [{'$facet': {'a': [{'$match': {'$where': 'true'}}]}}]), {'count': 'q', 'query': {'$where': 'this.qty > 3'}}, {'distinct': 'q', 'key': 'k', 'query': {'$where': 'this.qty > 5'}},
    {'update': 'q', 'updates': [{'q': {}, 'u': [{'$match': {'$where': 'true'}}]}]}, {'update': 'q', 'updates': [{'q': {}, 'u': {'$pull': {'tags': {'$where': 'true'}}}}]},
    {'update': 'q', 'updates': [{'q': {}, 'u': {'$set': {'tags.$[i]': 1}}, 'arrayFilters': [{'$where': 'true'}]}]}, {'update': 'q', 'updates': [{'q': {'$where': 'nope()'}, 'u': {'$set': {'a': 1}}}]},
    {'delete': 'q', 'deletes': [{'q': {'$where': 'nope()'}, 'limit': 0}]}, {'findAndModify': 'q', 'query': {'$where': 'nope()'}, 'remove': True}, {'count': 'q', 'query': {'$where': 'nope()'}}, {'distinct': 'q', 'key': 'k', 'query': {'$where': 'nope()'}},
    {'createIndexes': 'q', 'indexes': [{'key': {'k': 1}, 'name': 'k_1', 'partialFilterExpression': {'$where': 'true'}}]},
    # $accumulator
    acc(), acc(finalize='function(s){return s.s / s.n}'), acc(by=None), acc(c='nope'), acc(init=J, accumulate='function(s, p){return s + p}'), acc(init='function(a, b){return a + b}', initArgs=['x', 'y'], accumulate='function(s, p){return s + p}'),
    acc(init='function(k){return {k: k, n: 0, s: 0}}', initArgs=['$k'], by={'k': '$k'}), acc(initArgs='$k'), acc(initArgs=5), acc(accumulateArgs='$tags', accumulate='function(s, ...a){return s.concat(a)}', init='function(){return []}'),
    acc(accumulateArgs='$k'), acc(accumulateArgs=5), acc(accumulateArgs=[]), acc(accumulateArgs=None), acc(init=None), acc(accumulate=None), acc(merge=None), acc(lang=None), acc(lang='x'), acc(lang=5), acc(zzz=1),
    acc(init=5), acc(init='$k'), acc(init={'$concat': ['a', 'b']}), acc(init={'$literal': J}, accumulate='function(s){return s + 1}'), acc(init=Code(J), accumulate=Code('function(s){return s + 1}')), acc(finalize=5), acc(merge=5), acc(merge='{{'),
    acc(init='function(){'), acc(accumulate='function(){'), acc(finalize='function(){'), acc(init='function(){throw "a"}'), acc(accumulate='function(){throw Error("b")}'), acc(accumulate='function(s){return s.x.y}'), acc(finalize='function(){return nope}'),
    acc(init='function(){}', accumulate='function(s){return typeof s}'), acc(init='function(){}', accumulate='function(s){return s}'), acc(accumulate='function(){}'), acc(finalize='function(){}'), acc(init='function(){return Symbol()}'), acc(accumulate='function(){return Symbol()}'),
    acc(init='function(){return []}', accumulate='function(s, x){s.push(x); return s}', accumulateArgs=['$at'], finalize='function(s){return s.length + ":" + s[0].toISOString()}'),
    acc(init='function(){return {}}', accumulate='function(s, t){for (const k of t) s[k] = (s[k] || 0) + 1; return s}', accumulateArgs=['$tags']), acc(accumulate='function(s, d){s.n += Object.keys(d).length; return s}', accumulateArgs=['$$ROOT']),
    acc(init='() => 0', accumulate='(s, p) => s + p', merge='(a, b) => a + b', finalize='s => -s'), acc(init='function(){return 0}', accumulate='function(s, a, b){return s + (b === undefined ? 1 : 0)}', accumulateArgs=['$_id', '$nope']),
    ('q', [{'$group': {'_id': '$k', 'r': {'$accumulator': 5}}}]), ('q', [{'$group': {'_id': '$k', 'r': {'$accumulator': 'x'}}}]), X({'$accumulator': {'init': J}}),
    ('q', [{'$bucket': {'groupBy': '$qty', 'boundaries': [0, 3, 9], 'output': {'r': acc()[1][0]['$group']['r']}}}]), ('q', [{'$setWindowFields': {'sortBy': {'_id': 1}, 'output': {'r': acc()[1][0]['$group']['r']}}}]),
    ('q', [{'$group': {'_id': None, 'a': acc()[1][0]['$group']['r'], 'b': {'$sum': '$price'}, 'c': acc(finalize='function(s){return s.n}')[1][0]['$group']['r']}}]),
    # limits
    limited({'find': 'q', 'filter': {'$where': 'while (true) ; return true'}, 'maxTimeMS': 200}), limited({'aggregate': 't', 'pipeline': X(fn('function(){for (;;) ;}', []))[1], 'cursor': {}, 'maxTimeMS': 200}),
    limited({'aggregate': 't', 'pipeline': X(fn('function(){for (;;) try { for (;;) ; } catch (e) { } finally { continue }}', []))[1], 'cursor': {}, 'maxTimeMS': 200}),
    js('var a = "x"; for (;;) a += a'), js('return "x".repeat(1 << 30)'), js('return "x".repeat(17000000)'), js('function f() { return f() } try { f() } catch (e) { return e.name + ": " + e.message }'),
    js('return JSON.parse("[".repeat(1e5) + "]".repeat(1e5)).length'), js('var a = []; for (var i = 0; i < 1e5; i++) a = [a]; try { JSON.stringify(a) } catch (e) { return e.message }'),
    js('return ' + '(' * 50 + '1' + ')' * 50), js('return ' + '+'.join(['1'] * 500)), js('var o = {}; for (var i = 0; i < 148; i++) o = {a: o}; return o'), js('var o = {}; for (var i = 0; i < 149; i++) o = {a: o}; return o'),
    js('var s = 0; for (var i = 0; i < 1e6; i++) s += i % 7; return s'), js('var o = {}; for (var i = 0; i < 1e5; i++) o["k" + i] = i; return Object.keys(o).length'), js('var a = []; for (var i = 0; i < 1e5; i++) a.push({i}); return a.filter(v => v.i % 3 == 0).length'),
    order_of_batches, two_functions_share, fresh_command, writes, upsert,
]
