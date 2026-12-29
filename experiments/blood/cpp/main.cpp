// The same measurements as rust/src/main.rs, in the same order and with the same data.
#include "server.hpp"
#include "snappy.hpp"
#include <chrono>
#include <fstream>
#include <iterator>
#include <string>

static u64 now() { return std::chrono::duration_cast<std::chrono::nanoseconds>(std::chrono::steady_clock::now().time_since_epoch()).count(); }
static u64 mix(u64 x) {
    u64 z = x * 0x9E3779B97F4A7C15 + 0x9E3779B97F4A7C15;
    z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9;
    z = (z ^ (z >> 27)) * 0x94D049BB133111EB;
    return z ^ (z >> 31);
}
static u64 fold(u64 h, u64 x) { return (h ^ x) * 0x9E3779B97F4A7C15 + (h >> 29); }
static u64 fold_bytes(u64 h, Slice d) {
    h = fold(h, d.size());
    size_t i = 0;
    for (; i + 8 <= d.size(); i += 8) h = fold(h, load<u64>(&d[i]));
    for (; i < d.size(); i++) h = fold(h, d[i]);
    return h;
}
// Key number i: a number as the index stores it, or a text of 14 letters.
static void key_of(bool txt, u64 i, u64 x, Bytes &k) {
    k.clear();
    if (txt) {
        put(k, text("0user"));
        u64 n = x % 10000000000;
        u8 digits[10];
        for (int j = 9; j >= 0; j--, n /= 10) digits[j] = '0' + n % 10;
        put(k, digits);
        k.insert(k.end(), 2, 0);
    } else {
        k.push_back(0x20);
        x = __builtin_bswap64(x);
        put(k, {reinterpret_cast<u8 *>(&x), 8});
    }
    put_be32(k, i);
}
static u64 rss() {
    std::ifstream f("/proc/self/status");
    for (std::string l; std::getline(f, l);)
        if (l.starts_with("VmRSS:")) return std::stoull(l.substr(6));
    return 0;
}
static void row(const std::string &name, u64 ops, u64 ns, u64 sum) { printf("rate %s %lu %lu %lu\n", name.c_str(), ops, ns, sum); }
static void spread(const std::string &name, std::vector<u32> &t) {
    std::sort(t.begin(), t.end());
    size_t n = t.size();
    printf("spread %s %u %u %u %u\n", name.c_str(), t[n / 2], t[n * 99 / 100], t[n * 999 / 1000], t[n - 1]);
}

static void index(bool txt, u64 n) {
    std::string name = txt ? ".text" : ".num";
    Tree t;
    Bytes k, out;
    k.reserve(64);
    out.reserve(64);
    std::vector<u32> took(n / 2, 1);
    u64 before = rss(), at = now();
    for (u64 i = 0; i < n / 2; i++) {
        key_of(txt, i, mix(i), k);
        t.insert(k);
    }
    row("insert" + name, n / 2, now() - at, t.len);
    for (u64 i = n / 2; i < n; i++) {
        key_of(txt, i, mix(i), k);
        u64 a = now();
        t.insert(k);
        took[i - n / 2] = now() - a;
    }
    spread("insert" + name, took);
    printf("mem %s %lu %lu %lu\n", name.c_str() + 1, t.mem(), rss() - before, t.bytes);

    u64 sum = 0;
    at = now();
    for (u64 i = 0; i < n; i++) {
        u64 j = mix(i + 77) % n;
        key_of(txt, j, mix(j), k);
        sum = fold(sum, t.rid_at(t.seek(k)));
    }
    row("seek" + name, n, now() - at, sum);
    for (u64 i = 0; i < n / 2; i++) {
        u64 j = mix(i + 99) % n;
        key_of(txt, j, mix(j), k);
        u64 a = now();
        sum = fold(sum, t.rid_at(t.seek(k)));
        took[i] = now() - a;
    }
    spread("seek" + name, took);

    sum = 0;
    at = now();
    for (u64 i = 0; i < n / 50; i++) {
        key_of(txt, 0, mix(i + 5000000000), k);
        Pos p = t.seek(k);
        for (int left = 100; left > 0 && t.read(p, out); left--) {
            sum = fold(sum, out.back());
            p = t.next(p);
        }
    }
    row("range100" + name, n / 50, now() - at, sum);

    sum = 0;
    at = now();
    for (Pos p = t.seek({}); t.read(p, out); p = t.next(p)) sum = fold(sum, out.back());
    row("scan" + name, n, now() - at, sum);
    for (Pos p = t.seek_back(text("\xFF\xFF")); t.read(p, out); p = t.prev(p)) sum = fold_bytes(sum, out);
    printf("check back%s %lu\n", name.c_str(), sum);

    sum = 0;
    at = now();
    for (u64 i = 0; i < n / 2; i++) {
        key_of(txt, i * 2, mix(i * 2), k);
        sum += t.remove(k);
    }
    row("remove" + name, n / 2, now() - at, sum);
    sum = 0;
    for (Pos p = t.seek({}); t.read(p, out); p = t.next(p)) sum = fold_bytes(sum, out);
    printf("check left%s %lu %lu %lu\n", name.c_str(), sum, t.len, t.mem());

    // in order, as the ids that clients make
    Tree u;
    at = now();
    for (u64 i = 0; i < n; i++) {
        key_of(txt, i, i * 3, k);
        u.insert(k);
    }
    row("append" + name, n, now() - at, u.mem());
}

// Random work with the kinds of keys that src/btree.rs is tested with: short, long, with long prefixes that differ early.
static void fuzz(u64 steps) {
    for (u64 mode = 0; mode < 5; mode++) {
        Tree t;
        Bytes k, out;
        u64 r = 9 + mode, sum = 0;
        for (u64 step = 0; step < steps; step++) {
            r = r * 6364136223846793005 + 1442695040888963407;
            u64 x = r >> 33 & 0xFFFFFFFF;
            k.clear();
            if (mode == 0) put(k, text(("user" + std::to_string(10000000 + x % 5000)).c_str()));
            else if (mode == 1) put_be32(k, x);
            else if (mode == 2) k.insert(k.end(), x % 700, 'a');
            else if (mode == 3) {
                k.insert(k.end(), x % 3 * 40, 'p');
                put(k, text(std::to_string(x % 900).c_str()));
            } else {
                k.push_back(x % 9 + 1);
                k.insert(k.end(), 1000, 'x');
                put_be32(k, x / 9 % 3000);
            }
            k.insert(k.end(), 2, 0);
            put_be32(k, x % 7);
            bool there = t.read(t.seek(k), out) && out == k;
            sum = fold(sum, there);
            // grow, then shrink to nothing
            if ((r >> 20) % 10 < (step < steps / 2 ? 7 : 2)) {
                if (!there) t.insert(k);
            } else {
                check(t.remove(k) == there, "remove");
                if (step > steps / 2 && t.read(t.seek(k), out)) {
                    k = out;
                    check(t.remove(k), "remove the next");
                }
            }
            if (t.read(t.seek_back(k), out)) sum = fold_bytes(sum, out);
            sum = fold(sum, t.count(text("\x01"), k, 1000));
            if (step % 1000 == 0)
                for (Pos p = t.seek({}); t.read(p, out); p = t.next(p)) sum = fold_bytes(sum, out);
        }
        printf("check fuzz%lu %lu %lu %lu\n", mode, sum, t.len, t.bytes);
    }
}

static void fields(Slice d, u64 rounds) {
    std::vector<size_t> at;
    for (size_t i = 0; i < d.size(); i += rd32(&d[i])) at.push_back(i);
    for (std::string name : {"_id", "city", "score", "nothing"}) {
        u64 sum = 0, a = now();
        for (u64 r = 0; r < rounds; r++)
            for (size_t from : at)
                if (auto e = get(d.subspan(from, rd32(&d[from])), text(name.c_str()))) sum = fold(sum, e->v.size() + e->v[0]);
        row("field." + name, at.size() * rounds, now() - a, sum);
    }
}

static void squeeze(const char *name, Slice d, u64 rounds) {
    constexpr size_t BLOCK = 32768;
    Pack s;
    Bytes out(most_packed(BLOCK) + SLACK), back(BLOCK + SLACK);
    std::vector<Bytes> packed;
    u64 sum = 0, bytes = 0, blocks = d.size() / BLOCK, all = blocks * BLOCK * rounds;
    for (u64 b = 0; b < blocks; b++) {
        size_t n = pack(s, d.subspan(b * BLOCK, BLOCK), out.data());
        packed.emplace_back(out.begin(), out.begin() + n);
        sum = fold_bytes(sum, packed.back());
        bytes += n;
        check(unpack(packed.back(), BLOCK, back.data()) && !memcmp(back.data(), &d[b * BLOCK], BLOCK), "there and back");
    }
    printf("check pack.%s %lu %lu\n", name, sum, bytes);
    u64 total = 0, good = 0, a = now();
    for (u64 r = 0; r < rounds; r++)
        for (u64 b = 0; b < blocks; b++) total += pack(s, d.subspan(b * BLOCK, BLOCK), out.data());
    row(std::string("pack.") + name, all, now() - a, total);
    a = now();
    for (u64 r = 0; r < rounds; r++)
        for (auto &p : packed)
            if (unpack(p, BLOCK, back.data())) good += 1 + back[7];
    row(std::string("unpack.") + name, all, now() - a, good);
}

static Bytes file(const char *path) {
    std::ifstream f(path, std::ios::binary);
    check(f.good(), path);
    return Bytes(std::istreambuf_iterator<char>(f), {});
}
int main(int argc, char **argv) {
    std::string what = argc > 1 ? argv[1] : "";
    if (what == "index") index(!strcmp(argv[2], "text"), strtoull(argv[3], 0, 10));
    else if (what == "fuzz") fuzz(strtoull(argv[2], 0, 10));
    else if (what == "fields") fields(file(argv[2]), strtoull(argv[3], 0, 10));
    else if (what == "squeeze") squeeze(argv[3], file(argv[2]), strtoull(argv[4], 0, 10));
    else if (what == "serve") serve(atoi(argv[2]));
    else puts("what?");
}
