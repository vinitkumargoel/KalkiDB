// Finding a field in a BSON document: src/bson.rs get(), val_size() and own_size().
#pragma once
#include "btree.hpp"

constexpr u8 STR = 2, I64 = 0x12;
// A field's type and value.
struct El {
    u8 t;
    Slice v;
};
inline size_t rd32(const u8 *p) { return load<u32>(p); }
constexpr size_t BAD = SIZE_MAX;
inline size_t nul(Slice d, size_t from) {
    auto p = from < d.size() ? static_cast<const u8 *>(memchr(d.data() + from, 0, d.size() - from)) : nullptr;
    return p ? p - d.data() : BAD;
}
inline size_t text_size(Slice v) {
    if (v.size() < 5) return BAD;
    size_t s = rd32(v.data());
    return s < 1 || s > v.size() - 4 || v[4 + s - 1] ? BAD : 4 + s;
}
// Size of a value that says itself how long it is, which may be more than there is.
[[gnu::noinline]] inline size_t own_size(u8 t, Slice v) {
    switch (t) {
    case 0x06: case 0x0A: case 0xFF: case 0x7F: return 0;
    case 0x13: return 16;
    case 0x02: case 0x0D: case 0x0E: return text_size(v);
    case 0x0C: {
        size_t n = text_size(v);
        return n == BAD ? BAD : n + 12;
    }
    case 0x03: case 0x04: case 0x0F: return v.size() < 5 || rd32(v.data()) < 5 ? BAD : rd32(v.data());
    case 0x05: return v.size() < 5 ? BAD : 5 + rd32(v.data());
    case 0x0B: {
        size_t a = nul(v, 0), b = a == BAD ? BAD : nul(v, a + 1);
        return b == BAD ? BAD : b + 1;
    }
    default: return BAD;
    }
}
// Size of a value of type t, or BAD when it does not fit in v.
[[gnu::always_inline]] inline size_t val_size(u8 t, Slice v) {
    size_t n;
    switch (t) {
    case 0x01: case 0x09: case 0x11: case 0x12: n = 8; break;
    case 0x10: n = 4; break;
    case 0x07: n = 12; break;
    case 0x08: n = 1; break;
    case 0x02: n = text_size(v); break;
    case 0x03: case 0x04: n = v.size() >= 5 && rd32(v.data()) >= 5 ? rd32(v.data()) : BAD; break;
    default: n = own_size(t, v);
    }
    return n <= v.size() ? n : BAD;
}
// The first field with this name. It looks at eight bytes of a name at once.
inline std::optional<El> get(Slice doc, Slice key) {
    if (doc.size() < 5) return {};
    size_t size = rd32(doc.data()), klen = key.size();
    if (size < 5 || size - 1 > doc.size()) return {};
    Slice d = doc.first(size - 1);
    // the name with the zero byte behind it, or its first eight bytes
    u64 want = 0, mask = ~0ull;
    if (klen >= 8) want = load<u64>(key.data());
    else {
        for (size_t j = 0; j < klen; j++) want |= u64(key[j]) << (8 * j);
        mask >>= 56 - 8 * klen;
    }
    size_t i = 4;
    while (i + 9 <= d.size()) {
        u64 w = load<u64>(&d[i + 1]);
        // byte by byte, so that the processor guesses the way through names of the usual lengths
        size_t name = 0;
        while (name < 8 && (w >> (8 * name) & 0xFF)) name++;
        if (name == 8) {
            size_t end = nul(d, i + 9);
            if (end == BAD) return {};
            name = end - (i + 1);
        }
        if (i + name + 2 > d.size()) return {};
        Slice v = d.subspan(i + name + 2);
        size_t n = val_size(d[i], v);
        if (n == BAD) return {};
        if ((w & mask) == want && name == klen && (name <= 8 || !memcmp(&d[i + 1], key.data(), klen))) return El{d[i], v.first(n)};
        i += name + 2 + n;
    }
    // one of the last few
    while (i < d.size()) {
        size_t end = nul(d, i + 1);
        if (end == BAD) return {};
        Slice v = d.subspan(end + 1);
        size_t n = val_size(d[i], v);
        if (n == BAD) return {};
        if (same_bytes(d.subspan(i + 1, end - i - 1), key)) return El{d[i], v.first(n)};
        i = end + 1 + n;
    }
    return {};
}
