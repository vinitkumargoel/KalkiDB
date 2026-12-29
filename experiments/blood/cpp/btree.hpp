// KalkiDB's in-memory B+tree (src/btree.rs), ported function by function. Every key ends in a 4-byte payload: the record id in a
// leaf, the child node in an inner node. A node stores the prefix its keys share once, then the key tails back to back.
#pragma once
#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <optional>
#include <span>
#include <utility>
#include <vector>

using u8 = uint8_t;
using u16 = uint16_t;
using u32 = uint32_t;
using u64 = uint64_t;
using Bytes = std::vector<u8>;
using Slice = std::span<const u8>;

inline void check(bool ok, const char *what) {
    if (!ok) {
        fprintf(stderr, "failed: %s\n", what);
        abort();
    }
}
template <class T> inline T load(const u8 *p) {
    T x;
    memcpy(&x, p, sizeof x);
    return x;
}
inline u32 be32(const u8 *p) { return __builtin_bswap32(load<u32>(p)); }
inline void put(Bytes &v, Slice b) { v.insert(v.end(), b.begin(), b.end()); }
inline void put_be32(Bytes &v, u32 x) {
    x = __builtin_bswap32(x);
    put(v, {reinterpret_cast<u8 *>(&x), 4});
}
inline Bytes concat(Slice a, Slice b) {
    Bytes v;
    v.reserve(a.size() + b.size());
    put(v, a);
    put(v, b);
    return v;
}
inline bool same_bytes(Slice a, Slice b) { return a.size() == b.size() && (a.empty() || !memcmp(a.data(), b.data(), a.size())); }
inline int cmp(Slice a, Slice b) {
    size_t n = std::min(a.size(), b.size());
    int c = n ? memcmp(a.data(), b.data(), n) : 0;
    return c ? c : (a.size() > b.size()) - (a.size() < b.size());
}
#ifdef WORDS
// Eight bytes at a time, as Blood's library does, and as `below` in rust/src/main.rs.
[[gnu::noinline]] inline bool below(Slice a, Slice b) {
    size_t n = std::min(a.size(), b.size()), i = 0;
    for (; i + 8 <= n; i += 8) {
        u64 x = __builtin_bswap64(load<u64>(&a[i])), y = __builtin_bswap64(load<u64>(&b[i]));
        if (x != y) return x < y;
    }
    for (; i < n; i++)
        if (a[i] != b[i]) return a[i] < b[i];
    return a.size() < b.size();
}
#else
inline bool below(Slice a, Slice b) { return cmp(a, b) < 0; }
#endif
inline size_t common(Slice a, Slice b) {
    size_t n = std::min(a.size(), b.size()), i = 0;
    while (i < n && a[i] == b[i]) i++;
    return i;
}

constexpr size_t MAX_BYTES = 3072, MIN_BYTES = 700;
constexpr u32 NONE = 0xFFFFFFFF;

struct Node {
    bool leaf = false;
    u32 prev = 0, next = 0;
    Bytes prefix;
    std::vector<u16> ends;
    Bytes data;

    template <class T> static void grow(std::vector<T> &v, size_t more) {
        if (v.capacity() - v.size() < more) v.reserve(v.size() + more + (v.size() + more) / 8);
    }
    template <class T> static void shrink(std::vector<T> &v) {
        std::vector<T> w;
        w.reserve(v.size() + v.size() / 8);
        w.insert(w.end(), v.begin(), v.end());
        v = std::move(w);
    }
    size_t n() const { return ends.size(); }
    size_t start(size_t i) const { return i ? ends[i - 1] : 0; }
    Slice tail(size_t i) const { return {data.data() + start(i), data.data() + ends[i]}; }
    u32 child(size_t i) const { return be32(data.data() + ends[i] - 4); }
    size_t bytes() const { return data.size() + 2 * n(); }
    size_t mem() const { return data.capacity() + 2 * ends.capacity() + prefix.capacity(); }
    // First entry not below key. Inner entries are compared without their payload.
    size_t lower(Slice key) const {
        size_t p = prefix.size(), m = std::min(key.size(), p);
        int c = cmp(key.first(m), Slice(prefix).first(m));
        if (c < 0) return 0;
        if (c > 0) return n();
        if (key.size() < p) return 0;
        Slice k = key.subspan(p);
        size_t cut = leaf ? 0 : 4, lo = 0, hi = n();
        while (lo < hi) {
            size_t mid = (lo + hi) / 2;
            Slice t = tail(mid);
            if (below(t.first(t.size() - cut), k)) lo = mid + 1;
            else hi = mid;
        }
        return lo;
    }
    Bytes full(size_t i) const { return concat(prefix, tail(i)); }
    // Shortens the shared prefix to `to` bytes.
    void shrink_prefix(size_t to) {
        Bytes moved(prefix.begin() + to, prefix.end()), d;
        std::vector<u16> e;
        d.reserve(data.size() + (moved.size() + 8) * (n() + 1));
        e.reserve(n() + 4);
        for (size_t i = 0; i < n(); i++) {
            put(d, moved);
            put(d, tail(i));
            e.push_back(d.size());
        }
        prefix.resize(to);
        data = std::move(d);
        ends = std::move(e);
    }
    void insert(size_t i, Slice key) {
        Slice body = key.first(key.size() - 4);
        if (!n()) prefix = Bytes(body.begin(), body.end()); // leave the payload out of the prefix
        size_t c = common(prefix, body);
        if (c < prefix.size()) shrink_prefix(c);
        Slice k = key.subspan(prefix.size());
        size_t at = start(i);
        grow(data, k.size());
        data.insert(data.begin() + at, k.begin(), k.end());
        grow(ends, 1);
        ends.insert(ends.begin() + i, at);
        for (size_t j = i; j < ends.size(); j++) ends[j] += k.size();
        check(data.size() <= 65535, "index node too large");
    }
    void remove(size_t i) {
        size_t a = start(i), b = ends[i];
        data.erase(data.begin() + a, data.begin() + b);
        ends.erase(ends.begin() + i);
        for (size_t j = i; j < ends.size(); j++) ends[j] -= b - a;
        // what many deletes leave behind is of use to others
        if (data.capacity() > 256 && data.size() < data.capacity() / 4 * 3) {
            shrink(data);
            shrink(ends);
        }
    }
    // Rebuilds from full keys with the longest shared prefix.
    void fill(std::span<const Bytes> keys) {
        Slice first = keys.front(), last = keys.back();
        size_t p = common(first.first(first.size() - 4), last.first(last.size() - 4)), len = 0;
        prefix = Bytes(first.begin(), first.begin() + p);
        for (auto &k : keys) len += k.size() - p;
        Bytes d;
        std::vector<u16> e;
        d.reserve(len);
        e.reserve(keys.size());
        for (auto &k : keys) {
            put(d, Slice(k).subspan(p));
            e.push_back(d.size());
        }
        data = std::move(d);
        ends = std::move(e);
        check(data.size() <= 65535, "index node too large");
    }
    std::vector<Bytes> all() const {
        std::vector<Bytes> v;
        v.reserve(n() + 1);
        for (size_t i = 0; i < n(); i++) v.push_back(full(i));
        return v;
    }
};

// A place in the tree, valid while the tree is unchanged.
struct Pos {
    u32 node;
    size_t i;
};

class Tree {
    std::vector<Node> nodes;
    std::vector<u32> free_;
    u32 root = 0;
    size_t held = 0;

    static Node empty(bool leaf) {
        Node n;
        n.leaf = leaf;
        n.prev = n.next = NONE;
        return n;
    }
    // Changes a node and counts what it holds.
    template <class F> void edit(u32 at, F f) {
        Node &n = nodes[at];
        size_t was = n.mem();
        f(n);
        held = held + n.mem() - was;
    }
    u32 alloc(Node n) {
        held += n.mem();
        if (free_.empty()) {
            nodes.push_back(std::move(n));
            return nodes.size() - 1;
        }
        u32 i = free_.back();
        free_.pop_back();
        nodes[i] = std::move(n);
        return i;
    }
    // Child entry to follow for key: the last whose separator is at or below it.
    static size_t descend(const Node &n, Slice key) {
        size_t i = n.lower(key), p = n.prefix.size();
        // equal separators belong to the right side
        if (i < n.n()) {
            Slice t = n.tail(i);
            if (key.size() >= p && same_bytes(key.first(p), n.prefix) && same_bytes(key.subspan(p), t.first(t.size() - 4))) return i;
        }
        return i ? i - 1 : 0;
    }
    using Path = std::vector<std::pair<u32, size_t>>;
    std::pair<Path, u32> path(Slice key) const {
        Path up;
        u32 at = root;
        while (!nodes[at].leaf) {
            size_t i = descend(nodes[at], key);
            up.push_back({at, i});
            at = nodes[at].child(i);
        }
        return {std::move(up), at};
    }
    u32 leaf_for(Slice key) const {
        u32 at = root;
        while (!nodes[at].leaf) at = nodes[at].child(descend(nodes[at], key));
        return at;
    }
    void unlink(u32 id) {
        u32 p = nodes[id].prev, x = nodes[id].next;
        if (p != NONE) nodes[p].next = x;
        if (x != NONE) nodes[x].prev = p;
        edit(id, [](Node &n) { n = Node(); });
        free_.push_back(id);
    }
    // Removes child entry i of node p, keeping the first separator below everything the node covers.
    void drop_child(u32 p, size_t i) {
        edit(p, [&](Node &n) {
            if (i || n.n() < 2) return n.remove(i);
            auto keys = n.all();
            keys[0] = concat(Slice(keys[0]).first(keys[0].size() - 4), Slice(keys[1]).last(4));
            keys.erase(keys.begin() + 1);
            n.fill(keys);
        });
    }
    Pos settle(Pos p) const {
        while (p.i >= nodes[p.node].n()) {
            u32 next = nodes[p.node].next;
            if (next == NONE) return {NONE, 0};
            p = {next, 0};
        }
        return p;
    }

  public:
    size_t len = 0, bytes = 0;
    Tree() { nodes.push_back(empty(true)); }

    // Adds a key (which must be new).
    void insert(Slice new_key) {
        auto [up, at] = path(new_key);
        len++;
        bytes += new_key.size();
        Bytes key(new_key.begin(), new_key.end());
        for (;;) {
            const Node &n = nodes[at];
            Slice k = key;
            size_t i = n.lower(n.leaf ? k : k.first(k.size() - 4));
            // The first child also holds what lies below its separator. When that part splits off, give the child a separator
            // below the new one.
            Bytes low;
            if (!n.leaf && !i) {
                low = concat(k.first(k.size() - 5), n.tail(0).last(4));
                i = 1;
            }
            size_t need = k.size() + 2;
            bool fits = n.bytes() + need <= MAX_BYTES || n.n() < 3;
            // a key that would undo a long shared prefix may overflow the node: split first
            size_t c = common(n.prefix, k.first(k.size() - 4));
            size_t blown = n.bytes() + need + low.size() + (n.prefix.size() - c) * n.n();
            if ((fits && blown <= 2 * MAX_BYTES) || (n.n() < 3 && blown < 60000) || !n.n()) {
                edit(at, [&](Node &n) {
                    if (!low.empty()) {
                        n.remove(0);
                        n.insert(0, low);
                    }
                    n.insert(i, key);
                });
                return;
            }
            // Split. Keys arriving in order leave full nodes behind.
            bool append = i == n.n() && n.next == NONE, lowered = !low.empty(), leafy = n.leaf;
            u32 next = n.next;
            auto keys = n.all();
            if (lowered) keys[0] = std::move(low);
            keys.insert(keys.begin() + i, std::move(key));
            size_t cut;
            if (append) cut = keys.size() - 1;
            else if (blown > 2 * MAX_BYTES && (!i || lowered)) cut = i + 1;
            else if (blown > 2 * MAX_BYTES && i + 1 == keys.size()) cut = i;
            else {
                size_t total = 0, acc = 0, j = 0;
                for (auto &k : keys) total += k.size();
                for (; j < keys.size(); j++) {
                    acc += keys[j].size();
                    if (acc * 2 >= total) break;
                }
                cut = std::clamp<size_t>(j, 1, keys.size() - 1);
            }
            std::span<const Bytes> both = keys;
            edit(at, [&](Node &n) { n.fill(both.first(cut)); });
            Node right;
            right.leaf = leafy;
            right.prev = at;
            right.next = next;
            right.fill(both.subspan(cut));
            u32 r = alloc(std::move(right));
            nodes[at].next = r;
            if (next != NONE) nodes[next].prev = r;
            // Shortest separator: above the left's last key, at or below the right's first.
            Slice b = keys[cut];
            Bytes sep = concat(b.first(leafy ? std::min(common(keys[cut - 1], b) + 1, b.size()) : b.size() - 4), {});
            put_be32(sep, r);
            if (!up.empty()) {
                at = up.back().first;
                up.pop_back();
                key = std::move(sep);
                continue;
            }
            Bytes first; // empty separator: below everything
            put_be32(first, at);
            Node top = empty(false);
            std::vector<Bytes> two{std::move(first), std::move(sep)};
            top.fill(two);
            root = alloc(std::move(top));
            return;
        }
    }
    bool remove(Slice key) {
        auto [up, at] = path(key);
        size_t i = nodes[at].lower(key), p = nodes[at].prefix.size();
        if (i >= nodes[at].n() || key.size() < p || !same_bytes(key.first(p), nodes[at].prefix) || !same_bytes(key.subspan(p), nodes[at].tail(i))) return false;
        edit(at, [&](Node &n) { n.remove(i); });
        len--;
        bytes -= key.size();
        while (!up.empty()) {
            auto [p, pi] = up.back();
            up.pop_back();
            if (nodes[at].bytes() >= MIN_BYTES) return true;
            if (!nodes[at].n()) {
                drop_child(p, pi);
                unlink(at);
            } else {
                // merge with a neighbour under the same parent when both fit in one node
                size_t li = pi ? pi - 1 : pi;
                if (li + 1 >= nodes[p].n()) return true;
                u32 l = nodes[p].child(li), r = nodes[p].child(li + 1);
                // an inner node's first separator may be empty: give it the one its parent holds
                Bytes sep = nodes[p].full(li + 1);
                auto keys = nodes[l].all(), rk = nodes[r].all();
                if (!nodes[l].leaf) rk[0] = concat(Slice(sep).first(sep.size() - 4), Slice(rk[0]).last(4));
                std::move(rk.begin(), rk.end(), std::back_inserter(keys));
                Slice a = keys.front(), b = keys.back();
                size_t p0 = common(a.first(a.size() - 4), b.first(b.size() - 4)), sum = 0;
                for (auto &k : keys) sum += k.size() - p0 + 2;
                if (sum > MAX_BYTES * 3 / 4) return true;
                edit(l, [&](Node &n) { n.fill(keys); });
                drop_child(p, li + 1);
                unlink(r);
            }
            at = p;
        }
        // the root: collapse a single-child inner node, reset an empty one
        while (!nodes[root].leaf && nodes[root].n() < 2) {
            if (!nodes[root].n()) {
                edit(root, [](Node &n) { n = empty(true); });
            } else {
                u32 old = root;
                root = nodes[old].child(0);
                edit(old, [](Node &n) { n = Node(); });
                free_.push_back(old);
            }
        }
        return true;
    }
    // First entry at or above key.
    Pos seek(Slice key) const {
        u32 at = leaf_for(key);
        return settle({at, nodes[at].lower(key)});
    }
    // Last entry below key.
    Pos seek_back(Slice key) const {
        u32 at = leaf_for(key);
        return prev({at, nodes[at].lower(key)});
    }
    Pos next(Pos p) const { return settle({p.node, p.i + 1}); }
    Pos prev(Pos p) const {
        while (!p.i) {
            u32 prev = nodes[p.node].prev;
            if (prev == NONE) return {NONE, 0};
            p = {prev, nodes[prev].n()};
        }
        return {p.node, p.i - 1};
    }
    // Copies the key at p into out. False at the end.
    bool read(Pos p, Bytes &out) const {
        if (p.node == NONE) return false;
        const Node &n = nodes[p.node];
        // sized first and then filled: two insert() at the end, each of which looks for room, took twice as long
        Slice t = n.tail(p.i);
        out.resize(n.prefix.size() + t.size());
        std::copy(t.begin(), t.end(), std::copy(n.prefix.begin(), n.prefix.end(), out.begin()));
        return true;
    }
    // The record id at the end of the key at p, which is not the end of the tree.
    u32 rid_at(Pos p) const {
        Slice t = nodes[p.node].tail(p.i);
        if (t.size() >= 4) return be32(t.data() + t.size() - 4);
        Bytes k = nodes[p.node].full(p.i);
        return be32(k.data() + k.size() - 4);
    }
    // Entries from lo up to hi. Stops once there are `most`.
    size_t count(Slice lo, Slice hi, size_t most) const {
        if (cmp(lo, hi) >= 0) return 0;
        Pos a = seek(lo);
        // most often both ends are in one leaf
        if (a.node != NONE) {
            size_t end = nodes[a.node].lower(hi);
            if (end < nodes[a.node].n()) return std::min(end > a.i ? end - a.i : 0, most);
        }
        Pos b = seek(hi);
        u32 at = a.node;
        size_t from = a.i, n = 0;
        while (at != NONE && at != b.node && n < most) {
            n += nodes[at].n() - from;
            at = nodes[at].next;
            from = 0;
        }
        if (at != NONE && at == b.node) n += b.i - from;
        return std::min(n, most);
    }
    // Memory held, roughly.
    size_t mem() const { return held + nodes.capacity() * sizeof(Node); }
};
