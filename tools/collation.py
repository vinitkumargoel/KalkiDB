#!/usr/bin/env python3
"""Writes src/types/collation.bin, the tables src/types/collation.rs reads, from ICU 57.1's own data files.

    curl -LO https://github.com/unicode-org/icu/releases/download/release-57-1/icu4c-57_1-src.tgz
    python3 tools/collation.py icu4c-57_1-src.tgz src/types/collation.bin

ICU 57.1 (CLDR 29, UCA 8) is what MongoDB sorts with. Its data is under the ICU license (Copyright (c) 1995-2016
International Business Machines Corporation and others; Copyright (c) 1991-2015 Unicode, Inc.), which allows use, copying
and distribution with that notice. The file format is described in src/types/collation.rs.
"""
import struct, sys, tarfile

SHA = "ff8c67cb65949b1e7808f2359f2b80f722697048e90e7cfc382ec1fe229e9581"
FALLBACK, IMPLICIT = 0xC0, 0xFFFFFFFF
MID = 32


def u16s(b): return struct.unpack("<%dH" % (len(b) // 2), b[: len(b) // 2 * 2])
def u32s(b): return struct.unpack("<%dI" % (len(b) // 4), b[: len(b) // 4 * 4])


# ---- reading ICU's files ----

def dat_items(d):
    """Files of an ICU .dat archive by name."""
    h = struct.unpack_from("<H", d)[0]
    n = struct.unpack_from("<I", d, h)[0]
    toc = [struct.unpack_from("<II", d, h + 4 + 8 * i) for i in range(n)]
    ends = [b for _, b in toc[1:]] + [len(d) - h]
    return {d[h + a : d.index(b"\0", h + a)].decode().split("/", 1)[1]: d[h + b : h + e] for (a, b), e in zip(toc, ends)}


class Bundle:
    """A compiled resource bundle, as nested dictionaries."""

    def __init__(self, f):
        b = self.b = f[struct.unpack_from("<H", f)[0] :]
        self.keys_top = struct.unpack_from("<I", b, 8)[0] * 4
        self.top = self.get(struct.unpack_from("<I", b)[0])

    def get(self, r):
        b, t, o = self.b, r >> 28, r & 0xFFFFFFF
        if t == 2 and o:
            n = struct.unpack_from("<H", b, o * 4)[0]
            return self.table(struct.unpack_from("<%dH" % n, b, o * 4 + 2), struct.unpack_from("<%dI" % n, b, (o * 4 + 2 + 2 * n + 3) & ~3))
        if t == 5:
            p = self.keys_top + o * 2
            n = struct.unpack_from("<H", b, p)[0]
            return self.table(struct.unpack_from("<%dH" % n, b, p + 2), [6 << 28 | x for x in struct.unpack_from("<%dH" % n, b, p + 2 + 2 * n)])
        if t in (2, 4, 5):
            return {}
        if t == 6:  # only short strings are needed, and those end with a zero
            p = e = self.keys_top + o * 2
            while b[e : e + 2] != b"\0\0":
                e += 2
            return b[p:e].decode("utf-16-le", "replace")
        if t == 1 and o:
            return b[o * 4 + 4 : o * 4 + 4 + struct.unpack_from("<I", b, o * 4)[0]]
        return ""

    def table(self, ks, rs):
        return {self.b[k : self.b.index(b"\0", k)].decode(): self.get(r) for k, r in zip(ks, rs)}


def trie(b):
    """Values of all code points in a serialized UTrie2 of 32-bit values."""
    n_index, n_data, _, _, high = struct.unpack_from("<5H", b, 6)
    n_data, high = n_data << 2, high << 11
    ix, dt = u16s(b[16 : 16 + 2 * n_index]), u32s(b[16 + 2 * n_index :])
    out = []
    for c in range(0, 0x110000, 32):
        if c >= high:
            out += [dt[n_data - 4]] * 32
            continue
        i = c >> 5
        if 0xD800 <= c < 0xDC00:
            i += 0x140
        elif c > 0xFFFF:
            i = ix[0x820 + (c >> 11)] + (i & 63)
        out += dt[ix[i] << 2 : (ix[i] << 2) + 32]
    return out


def uchars_trie(u, p, pre=()):
    """(string, value) pairs of a serialized UCharsTrie."""
    def value(lead, p):
        if lead < 0x4000: return lead, p
        if lead < 0x7FFF: return (lead - 0x4000) << 16 | u[p], p + 1
        return u[p] << 16 | u[p + 1], p + 2

    def delta(p):
        d = u[p]
        if d < 0xFC00: return p + 1 + d
        if d == 0xFFFF: return p + 3 + (u[p + 1] << 16 | u[p + 2])
        return p + 2 + ((d - 0xFC00) << 16 | u[p + 1])

    def skip(p): return p + (1 if u[p] < 0xFC00 else 3 if u[p] == 0xFFFF else 2)

    def branch(p, n):
        while n > 5:
            yield from branch(delta(p + 1), n >> 1)
            p, n = skip(p + 1), n - (n >> 1)
        for _ in range(n - 1):
            v, q = value(u[p + 1] & 0x7FFF, p + 2)
            if u[p + 1] & 0x8000:
                yield pre + (u[p],), v
            else:
                yield from uchars_trie(u, q + v, pre + (u[p],))
            p = q
        yield from uchars_trie(u, p + 1, pre + (u[p],))

    n = u[p]
    p += 1
    if n >= 0x40:
        if n & 0x8000:
            yield pre, value(n & 0x7FFF, p)[0]
            return
        if n < 0x4040: v = (n >> 6) - 1
        elif n < 0x7FC0: v, p = ((n & 0x7FC0) - 0x4040) << 10 | u[p], p + 1
        else: v, p = u[p] << 16 | u[p + 1], p + 2
        yield pre, v
        n &= 0x3F
    if n >= 0x30:
        k = n - 0x2F
        yield from uchars_trie(u, p + k, pre + tuple(u[p : p + k]))
    else:
        if n == 0:
            n, p = u[p], p + 1
        yield from branch(p, n + 1)


NAMES = "reorder table trie r8 ces r10 ce32s elements contexts unsafe latin scripts compressible r18".split()


class Coll:
    """The parts of one collation's binary data."""

    def __init__(self, f):
        b = f[struct.unpack_from("<H", f)[0] :] if f[2:4] == b"\xda\x27" else f
        n = struct.unpack_from("<i", b)[0]
        ix = struct.unpack_from("<%di" % n, b)
        self.options, self.jamo = ix[1] & 0xFFFF, ix[4] if n > 4 else -1
        for i, name in enumerate(NAMES, 5):
            setattr(self, name, b[ix[i] : ix[i + 1]] if i + 1 < n else b"")
        self.ces = struct.unpack("<%dQ" % (len(self.ces) // 8), self.ces[: len(self.ces) // 8 * 8])
        self.ce32s, self.contexts, self.codes = u32s(self.ce32s), u16s(self.contexts), u32s(self.reorder)
        self.values = trie(self.trie) if self.trie else None


# ---- writing ours ----

def simple_ce(v):
    if v & 0xFF < 0xC0: return (v >> 16) << 48 | (v >> 8 & 0xFF) << 24 | (v & 0xFF) << 8
    if v & 0xFF == 0xC1: return (v >> 8) << 40 | 0x05000500
    assert v & 0xFF == 0xC2
    return v & ~0xFF


class Pool:
    """Lists of values stored once each; a list may lie inside another."""

    def __init__(self): self.v, self.at = [], {}

    def add(self, l):
        l = tuple(l)
        if l not in self.at:
            n = len(l)
            self.at[l] = next((i for i in range(len(self.v) - n + 1) if self.v[i] == l[0] and tuple(self.v[i : i + n]) == l), len(self.v))
            if self.at[l] == len(self.v):
                self.v += l
        return self.at[l]


ces, ce32s, nodes, node_at = Pool(), Pool(), bytearray(2), {}


def node(value, kids):
    """A matching tree's node: kids is {code unit: node, or the value of one without kids}. Equal nodes are stored once."""
    k = (value, tuple(sorted(kids.items())))
    if k not in node_at:
        node_at[k] = len(nodes) // 2
        ks = sorted(kids)
        final = all(isinstance(x, tuple) for x in kids.values())
        nodes.extend(struct.pack("<H", len(ks) << 2 | final << 1 | (value is not None)))
        if value is not None: nodes.extend(struct.pack("<I", value))
        nodes.extend(struct.pack("<%dH" % len(ks), *ks))
        if final: nodes.extend(struct.pack("<%dI" % len(ks), *(kids[x][0] for x in ks)))
        else:
            at = len(nodes)
            nodes.extend(bytes(2 * len(ks)))
            for i, x in enumerate(ks):
                struct.pack_into("<H", nodes, at + 2 * i, node(kids[x][0], {}) if isinstance(kids[x], tuple) else kids[x])
        assert len(nodes) < 0x20000
    return node_at[k]


def tree(entries, default=None):
    kids = {}
    for s, v in entries:
        if s: kids.setdefault(s[0], []).append((s[1:], v))
    own = [v for s, v in entries if not s]
    if default is None and own and not kids: return own
    return node(own[0] if own else default, {c: tuple(r) if isinstance(r := tree(l), list) else r for c, l in kids.items()})


def second_index(s):
    """Hanja secondary weights as numbers below 2048."""
    r = (s >> 8) - 0x46 if s & 0xFF == 0 else 57 + ((s >> 8) - 0x79) * 255 + (s & 0xFF) - 1
    assert 0 <= r < 2048
    return r


def text(units): return struct.pack("<%dH" % len(units), *units).decode("utf-16-le")


def key(c):
    """A character of a contraction in 16 bits: the few above U+FFFF are numbered in place of the surrogates."""
    return c if c < 0x10000 else 0xD800 + big.index(c)


big = []


class Mover:
    """Turns one collation's CE32s into ones that point into the shared pools."""

    def __init__(self, c, syllables): self.c, self.memo, self.syl, self.suffixes = c, {}, syllables, set()

    def __call__(self, v):
        if v & 0xC0 != 0xC0 or v == IMPLICIT: return v
        if v not in self.memo: self.memo[v] = self.move(v)
        return self.memo[v]

    def move(self, v):
        c, t, i, n = self.c, v & 15, v >> 13, v >> 8 & 31
        if t in (5, 6):
            l = [simple_ce(x) for x in c.ce32s[i : i + n]] if t == 5 else list(c.ces[i : i + n])
            s = self.syl.get(tuple(x >> 32 for x in l))
            if s is not None and all(x & 0xFFFFFFFF == 0x05000500 for x in l[:-1]) and l[-1] & 0xFFFF == 0x500 and l[-1] >> 16 & 0xFFFF != 0x500:
                x = s << 11 | second_index(l[-1] >> 16 & 0xFFFF)
                return (x & 0xFFFFFF) << 8 | 0xC7 | x >> 24 << 4
            return (ce32s.add(c.ce32s[i : i + n]) if t == 5 else ces.add(l)) << 13 | v & 0x1FFF
        if t in (8, 9):
            u = c.contexts
            entries = [(s, self(x)) for s, x in uchars_trie(u, i + 2)]
            entries = [(tuple(key(ord(x)) for x in text(s)), v) for s, v in entries]
            for s, _ in entries:
                self.suffixes.update(s)
            return tree(entries, self(u[i] << 16 | u[i + 1])) << 13 | v & 0x1FFF
        if t == 10: return ce32s.add([self(c.ce32s[i])]) << 13 | v & 0x1FFF
        if t == 11: return self(c.ce32s[0])
        assert t in (0, 1, 2, 4, 12), hex(v)
        return v


def in_order(c, v, ces):
    """The CE32 of a character in a range whose primary weights go up in code point order."""
    d = ces[v >> 13]
    p, n = d >> 32, (c - (d >> 8 & 0xFFFFFF)) * (d & 0x7F)
    lo, size = (4, 251) if d & 0x80 else (2, 254)
    n += (p >> 8 & 0xFF) - 2
    q = p & 0xFF000000 | (n % 254 + 2) << 8
    n = n // 254 + (p >> 16 & 0xFF) - lo
    return q + ((n // size) << 24) | (n % size + lo) << 16 | 0xC1


# How long primary weights of Han characters and Hanja become consecutive numbers.
def as_han(v):
    a, b, c = v >> 24, v >> 16 & 0xFF, v >> 8 & 0xFF
    return ((a - 0xFB) * 254 + b - 2) * 127 + (c - 2) // 2 if v & 0xFF == 0xC1 and 0xFB <= a <= 0xFD and b >= 2 and c >= 2 and c % 2 == 0 else None
def as_hanja(v): return v >> 8 | (v >> 4 & 3) << 24 if v & 0xCF == 0xC7 else None


leaves, leaf_at, leaf_dir, mids, mid_at = bytearray(), {}, [], [], {}


def packed(xs):
    w = max(xs, default=0).bit_length()
    return w, sum(x << w * i for i, x in enumerate(xs)).to_bytes((w * len(xs) + 7) // 8, "little")


def leaf(vs):
    """Stores a block of values the shortest way: a mask of those that are not the default, then a first value and either
    each one's distance from it or, for runs, a mask of where a value is not one more than the last and by how much."""
    vs = tuple(vs)
    if vs in leaf_at: return leaf_at[vs]
    best = None
    for kind, default in enumerate((None, FALLBACK, IMPLICIT, 0)):
        rest = [v for v in vs if v != default]
        if kind and len(rest) == len(vs): continue
        head = struct.pack("<I", sum(1 << i for i, v in enumerate(vs) if v != default)) if kind else b""
        for conv, f in enumerate((0, 8, 13, 16, as_han, as_hanja)):
            if callable(f):
                xs, unit = [f(v) for v in rest], 1
                if None in xs: continue
            else:
                xs, unit = rest, 1 << f
                if len({v % unit for v in xs}) > 1: continue
            low = min(xs, default=0)
            w, bits = packed([(x - low) // unit for x in xs])
            options = [(0, w, head + struct.pack("<I", low) * (xs != []) + bits)]
            jumps = [(y - x) // unit - 1 for x, y in zip(xs, xs[1:])]
            low = min((j for j in jumps if j), default=0)
            w, bits = packed([j - low for j in jumps if j])
            if xs and w <= 32: options.append((1, w, head + struct.pack("<III", xs[0], sum(1 << i for i, j in enumerate(jumps, 1) if j), low & 0xFFFFFFFF) + bits))
            for step, w, b in options:
                if best is None or len(b) < len(best[0]): best = b, conv, w, kind, step
    b, conv, w, kind, step = best
    at = leaves.find(b)
    if at < 0:
        at = len(leaves)
        leaves.extend(b)
    assert at < 1 << 20
    leaf_at[vs] = len(leaf_dir)
    leaf_dir.append(at | w << 20 | conv << 26 | kind << 29 | step << 31)
    return leaf_at[vs]


def table(vs):
    """Two index levels over the leaves; returns the first: blocks up to U+2FFFF, one for all others, and U+E0000."""
    assert all(vs[c] == vs[-1] for c in range(0x30000, 0x110000) if c >> 10 != 0x380)
    top = []
    for a in (*range(0, 0x30001, 32 * MID), 0xE0000):
        m = tuple(leaf(vs[i : i + 32]) for i in range(a, a + 32 * MID, 32))
        if m not in mid_at:
            mid_at[m] = len(mids) // MID
            mids.extend(m)
        top.append(mid_at[m])
    return top


class Scripts:
    """Moves whole scripts for a list of script codes, as CollationData::makeReorderRanges does."""

    def __init__(self, b):
        u = u16s(b)
        self.n, self.index, self.starts = u[0], u[1 : 17 + u[0]], u[17 + u[0] :]
        while self.starts[-1] != 0xFF00: self.starts = self.starts[:-1]

    def group(self, code):
        if code < self.n: return self.index[code]
        return self.index[self.n + code - 0x1000] if 0x1000 <= code < 0x1008 else 0

    def last_primary(self, code): return (self.starts[self.group(code) + 1] << 16) - 1

    def ranges(self, codes, latin_moves=False):
        st, tab = self.starts, [0] * len(self.starts)
        for r in (0x100E, 0x100F):
            if self.index[self.n + r - 0x1000]: tab[self.index[self.n + r - 0x1000]] = 0xFF
        low, high = st[1], st[-1]

        def add_low(i, low):
            if st[i] & 0xFF < low & 0xFF: low += 0x100
            tab[i] = low >> 8
            return (low & 0xFF00) + (st[i + 1] & 0xFF00) - (st[i] & 0xFF00) | st[i + 1] & 0xFF

        def add_high(i, high):
            if st[i + 1] & 0xFF > high & 0xFF: high -= 0x100
            high = (high & 0xFF00) - ((st[i + 1] & 0xFF00) - (st[i] & 0xFF00)) | st[i] & 0xFF
            tab[i] = high >> 8
            return high

        special = {c for c in codes if 0x1000 <= c < 0x1008}
        for i in range(8):
            if self.index[self.n + i] and 0x1000 + i not in special: low = add_low(self.index[self.n + i], low)
        skipped = 0
        if not special and codes[0] == 25 and not latin_moves:
            skipped, low = st[self.index[25]] - low, st[self.index[25]]
        todo, to_end = list(codes), False
        while todo:
            s = todo.pop(0)
            if s == 103:  # Zzzz: all other scripts go here
                to_end = True
                while todo:
                    i = self.group(todo.pop())
                    if i: high = add_high(i, high)
                break
            i = self.group(s)
            if i: low = add_low(i, low)
        for i in range(1, len(st) - 1):
            if tab[i] == 0:
                if not to_end and st[i] > low: low = st[i]
                low = add_low(i, low)
        if low > high:
            assert low - (skipped & 0xFF00) <= high
            return self.ranges(codes, True)
        out, offset, i = [], 0, 1
        while True:
            nxt = offset
            while i < len(st) - 1:
                if tab[i] != 0xFF:
                    nxt = tab[i] - (st[i] >> 8)
                    if nxt != offset: break
                i += 1
            if offset or i < len(st) - 1: out.append(st[i] << 16 | offset & 0xFFFF)
            if i == len(st) - 1: return out
            offset, i = nxt, i + 1


def permutation(ranges):
    t, b = [0] * 256, 0
    for r in ranges:
        while b < r >> 24:
            t[b] = b + r & 0xFF
            b += 1
        if r & 0xFF0000: b = (r >> 24) + 1
    t[b:] = range(b, 256)
    return bytes(t)


def normalization(text):
    """Values with the combining classes of the first and last character of each code point's decomposition, and where that is."""
    ccc, dec = {}, {}
    for l in text.splitlines():
        l = l.split("#")[0].strip()
        if not l or l[0] in "*": continue
        for sep, d in ((":", ccc), ("=", dec), (">", dec)):
            if sep in l:
                a, b = l.split(sep)
                a = [int(x, 16) for x in a.split("..")]
                for c in range(a[0], a[-1] + 1): d[c] = int(b) if sep == ":" else [int(x, 16) for x in b.split()]
                break
    def full(c): return [y for x in dec[c] for y in full(x)] if c in dec else [c]
    pool, vs = bytearray(1), [0] * 0x110000
    for c in sorted(set(ccc) | set(dec)):
        f = full(c)
        vs[c] = ccc.get(f[0], 0) << 8 | ccc.get(f[-1], 0)
        if c in dec:
            s = "".join(map(chr, f)).encode()
            at = pool.find(bytes([len(s)]) + s)
            if at < 0:
                at = len(pool)
                pool.extend(bytes([len(s)]) + s)
            vs[c] |= at << 16
    return vs, pool


def main(tgz, out):
    import hashlib
    assert hashlib.sha256(open(tgz, "rb").read()).hexdigest() == SHA, "not the ICU 57.1 source archive"
    tar = tarfile.open(tgz)
    read = lambda n: tar.extractfile("icu/source/data/" + n).read()
    items = dat_items(read("in/icudt57l.dat"))
    root = Coll(items["coll/ucadata.icu"])
    scripts = Scripts(root.scripts)
    j = [simple_ce(x) for x in root.ce32s[root.jamo : root.jamo + 67]]
    syllables = {tuple(x >> 32 for x in (j[l], j[19 + v]) + ((j[39 + t],) if t else ())): (l * 21 + v) * 28 + t for l in range(19) for v in range(21) for t in range(28)}
    bundles = {k[5:-4]: Bundle(v).top for k, v in items.items() if k.startswith("coll/") and k.endswith(".res") and "res_index" not in k}
    # MongoDB leaves out aliases and empty bundles, and adds Afrikaans.
    names = sorted([k for k, v in bundles.items() if "%%ALIAS" not in v and "___" not in v and not k.endswith("_") and "__" not in k and k != "root"] + ["af"])
    bundles["af"] = {}
    colls = [root] + [Coll(v["%%CollationBin"]) for b in bundles.values() for v in (b.get("collations") or {}).values() if isinstance(v, dict) and "%%CollationBin" in v]

    for f in colls:
        for u, v in ((f.contexts, x) for x in (*(f.values or ()), *f.ce32s)):
            if v & 0xCE == 0xC8: big.extend(c for t, _ in uchars_trie(u, (v >> 13) + 2) for c in map(ord, text(t)) if c > 0xFFFF)
    big[:] = sorted(set(big))
    records, record_at, tops, root_values = [], {}, [], []

    def record(f):
        if f in record_at: return record_at[f]
        c = Coll(f)
        move = Mover(c, {} if f == items["coll/ucadata.icu"] else syllables)
        vs = [move(in_order(i, v, c.ces) if v & 0xCF == 0xCE else v) for i, v in enumerate(c.values or [])]
        if not records: root_values.extend(vs)
        else: vs = [FALLBACK if v == r and v & 0xCF != 0xCC else v for v, r in zip(vs, root_values)]
        top = table(vs) if vs else []
        jamo = ce32s.add([move(x) for x in c.ce32s[c.jamo : c.jamo + 67]]) if c.jamo >= 0 else 0xFFFF
        codes = [x for x in c.codes if x < 0x10000]
        ranges = scripts.ranges(codes) if codes else []
        assert not codes or permutation(ranges) == c.table[:256]
        inner = sum(1 << x for x in move.suffixes if x < 128)
        if top not in tops: tops.append(top)
        record_at[f] = len(records)
        records.append((c.options, jamo, tops.index(top), inner, ranges))
        return record_at[f]

    record(items["coll/ucadata.icu"])
    norm, decomps = normalization(read("unidata/norm2/nfc.txt").decode())
    norm_top = table(norm)

    lines = []
    for n in names + ["root"]:
        types, chain, default = {}, n, None
        while chain:
            t = bundles.get(chain, {}).get("collations") or {}
            default = default or t.get("default")
            for k, v in t.items():
                if isinstance(v, dict): types.setdefault(k, record(v["%%CollationBin"]) if "%%CollationBin" in v else 255)
            chain = chain.rpartition("_")[0]
        types.setdefault("standard", 0)
        lines.append(" ".join([n, default or "standard"] + ["%s=%d" % x for x in sorted(types.items())]))

    tables, top_at = b"", []
    for t in tops + [norm_top]:
        top_at.append(len(tables) // 2)
        other = max(set(t), key=t.count) if t else 0
        l = [x for i, m in enumerate(t) if m != other for x in (i, m)]
        tables += struct.pack("<%dH" % (len(l) + 2), len(l) // 2, other, *l)
    recs, rec_ix = b"", []
    for o, jamo, top, inner, ranges in records:
        rec_ix.append(len(recs))
        recs += struct.pack("<HHHH16s%dI" % len(ranges), o, jamo, top_at[top] if tops[top] else 0xFFFF, len(ranges), inner.to_bytes(16, "little"), *ranges)
    comp = sum(1 << i for i, x in enumerate(root.compressible[:256]) if x)
    fixed = comp.to_bytes(32, "little") + struct.pack("<III", scripts.last_primary(0x1000), scripts.last_primary(0x1001), top_at[-1])
    # Expansions hold few different values: they are stored as numbers in a list of those.
    words = sorted(set(ce32s.v))
    lows = sorted({x & 0xFFFFFFFF for x in ces.v})
    assert len(lows) <= 256
    word_at, low_at = {x: i for i, x in enumerate(words)}, {x: i for i, x in enumerate(lows)}
    parts = dict(
        fixed=fixed, names="\n".join(lines).encode(), recix=struct.pack("<%dH" % len(rec_ix), *rec_ix), recs=recs, tops=tables, mids=struct.pack("<%dH" % len(mids), *mids),
        dir=struct.pack("<%dI" % len(leaf_dir), *leaf_dir), leaves=bytes(leaves) + bytes(8), words=struct.pack("<%dI" % len(words), *words),
        ce32s=struct.pack("<%dH" % len(ce32s.v), *(word_at[x] for x in ce32s.v)), lows=struct.pack("<%dI" % len(lows), *lows),
        ces=b"".join(struct.pack("<IB", x >> 32, low_at[x & 0xFFFFFFFF]) for x in ces.v), big=struct.pack("<%dI" % len(big), *big), nodes=bytes(nodes), decomps=bytes(decomps))
    head, body = [], b""
    for v in parts.values():
        head.append(4 * (len(parts) + 1) + len(body))
        body += v
    head.append(4 * (len(parts) + 1) + len(body))
    data = struct.pack("<%dI" % len(head), *head) + body
    open(out, "wb").write(data)
    print(len(data), {k: len(v) for k, v in parts.items()}, len(records), "collations", len(names), "locales")


if __name__ == "__main__":
    main(*sys.argv[1:])
