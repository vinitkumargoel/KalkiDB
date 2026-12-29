// Snappy as in src/compress.rs: the same matches, so the same bytes. Like the Rust it writes through pointers when expanding; it
// does so when compressing too, where the Rust appends to a vector.
#pragma once
#include "btree.hpp"
#include <bit>

constexpr size_t SLACK = 32;
// Marks where 5-byte strings were last seen. Positions keep growing from message to message, so the table needs no clearing.
struct Pack {
    std::vector<u32> seen = std::vector<u32>(1 << 14);
    u32 base = 1;
};
// How many bytes from a and b on are the same, with b < end.
inline size_t same(const u8 *d, size_t a, size_t b, size_t end) {
    size_t n = 0;
    for (; b + n + 8 <= end; n += 8)
        if (u64 x = load<u64>(d + a + n) ^ load<u64>(d + b + n)) return n + std::countr_zero(x) / 8;
    while (b + n < end && d[a + n] == d[b + n]) n++;
    return n;
}
inline u8 *put_lit(u8 *o, Slice d, size_t at, size_t n) {
    if (!n) return o;
    size_t v = n - 1;
    if (v < 60) *o++ = v << 2;
    else {
        size_t k = v < 1 << 8 ? 0 : v < 1 << 16 ? 1 : v < 1 << 24 ? 2 : 3;
        *o++ = (60 + k) << 2;
        for (size_t j = 0; j <= k; j++) *o++ = v >> (8 * j);
    }
    // a fixed 16 bytes is cheaper than a call for a few
    if (n <= 16 && at + 16 <= d.size()) memcpy(o, d.data() + at, 16);
    else memcpy(o, d.data() + at, n);
    return o + n;
}
inline size_t most_packed(size_t n) { return 32 + n + n / 6; }

// Compresses d to out, which has room for most_packed() bytes and SLACK. Says how many there are.
[[gnu::noinline]] inline size_t pack(Pack &s, Slice in, u8 *out) {
    const u8 *d = in.data();
    size_t len = in.size(), n = len;
    u8 *o = out;
    for (; n >= 128; n >>= 7) *o++ = n | 128;
    *o++ = n;
    size_t bits = std::clamp<size_t>(std::bit_width(std::max<size_t>(len, 1)), 8, 14);
    if (s.base + u64(len) > 0xFFFFFFFF) {
        std::fill(s.seen.begin(), s.seen.end(), 0);
        s.base = 1;
    }
    u32 base = s.base, *seen = s.seen.data();
    s.base += len;
    auto hash = [shift = 64 - bits](u64 v) { return (v << 24) * 0x9E3779B185EBCA87 >> shift; };
    size_t i = 0, lit = 0;
    while (i + 9 <= len) {
        u64 v = load<u64>(d + i);
        u32 &slot = seen[hash(v)];
        size_t c = u32(slot - base);
        slot = base + i;
        if (!(c < i && i - c <= 65535 && load<u32>(d + c) == u32(v))) {
            // look less closely the longer nothing is found
            i += 1 + ((i - lit) >> 6);
            continue;
        }
        size_t ml = 4;
        while (i > lit && c > 0 && d[i - 1] == d[c - 1]) i--, c--, ml++;
        ml += same(d, c + ml, i + ml, len);
        size_t off = i - c, start = i;
        o = put_lit(o, in, lit, i - lit);
        i += ml;
        lit = i;
        while (ml > 0) {
            if (ml >= 4 && ml < 12 && off < 2048) {
                *o++ = off >> 8 << 5 | (ml - 4) << 2 | 1;
                *o++ = off;
                break;
            }
            // leave at least 4 for the last piece, which may then take the short form
            size_t k = ml > 64 && ml < 68 ? 60 : std::min<size_t>(ml, 64);
            *o++ = (k - 1) << 2 | 2;
            *o++ = off;
            *o++ = off >> 8;
            ml -= k;
        }
        if (i + 9 <= len)
            for (size_t k : {start + 2, i - 2}) seen[hash(load<u64>(d + k))] = base + k;
    }
    return put_lit(o, in, lit, len - lit) - out;
}

// Copies len bytes that start dist back. They may overlap what is being written; there is SLACK behind them.
[[gnu::always_inline]] inline void copy_back(u8 *t, size_t dist, size_t len) {
    if (dist >= 16) {
        for (size_t k = 0; k < len; k += 16) memcpy(t + k, t + k - dist, 16);
    } else if (dist == 1) {
        memset(t, t[-1], len);
    } else {
        // repeat the pattern bytewise until whole words can be copied from a multiple of dist
        size_t far = dist * ((7 + dist) / dist), k = 0;
        for (size_t head = std::min(len, far - dist); k < head; k++) t[k] = *(t + k - dist);
        for (; k < len; k += 8) memcpy(t + k, t + k - far, 8);
    }
}
// Expands in to the size bytes it stands for, at out, which has SLACK more. False when it is not that.
[[gnu::noinline]] inline bool unpack(Slice in, size_t size, u8 *out) {
    const u8 *d = in.data();
    size_t len = in.size(), i = 0, n = 0;
    if (size > len * 22) return false;
    u64 said = 0;
    for (;;) {
        if (i >= len || i == 5) return false;
        u8 b = d[i];
        said |= u64(b & 127) << (7 * i++);
        if (b < 128) break;
    }
    if (said != size) return false;
    while (i < len) {
        size_t tag = d[i], v = 0;
        if (i + 5 <= len) v = load<u32>(d + i + 1);
        else
            for (size_t j = 0; j + i + 1 < len; j++) v |= size_t(d[i + 1 + j]) << (8 * j);
        i++;
        if (!(tag & 3)) {
            size_t l = tag >> 2;
            if (l >= 60) {
                size_t k = l - 59;
                l = v & (0xFFFFFFFFu >> (32 - 8 * k));
                i += k;
            }
            l++;
            if (i > len || l > len - i || l > size - n) return false;
            if (l <= 16 && len - i >= 16) memcpy(out + n, d + i, 16);
            else memcpy(out + n, d + i, l);
            i += l;
            n += l;
            continue;
        }
        size_t off = v, l = 1 + (tag >> 2);
        switch (tag & 3) {
        case 1: off = tag >> 5 << 8 | (v & 255), l = 4 + (tag >> 2 & 7), i += 1; break;
        case 2: off = v & 0xFFFF, i += 2; break;
        default: i += 4;
        }
        if (i > len || off - 1 >= n || l > size - n) return false;
        copy_back(out + n, off, l);
        n += l;
    }
    return n == size;
}
