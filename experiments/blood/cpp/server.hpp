// A small server around the components, the same as blood/server.blood, where the protocol is described.
#pragma once
#include "bson.hpp"
#include <memory>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <sys/epoll.h>
#include <sys/socket.h>
#include <unistd.h>

inline Slice text(const char *s) { return {reinterpret_cast<const u8 *>(s), strlen(s)}; }
struct Db {
    Bytes docs, key;
    std::vector<u64> at;
    Tree ids, mails;

    void id_key(u64 id) {
        key.assign(1, 0x20);
        id = __builtin_bswap64(id);
        put(key, {reinterpret_cast<u8 *>(&id), 8});
    }
    void mail_key(Slice mail) {
        key.assign(1, 0x30);
        put(key, mail);
        key.insert(key.end(), 2, 0);
    }
    bool insert(Slice doc) {
        auto id = get(doc, text("_id")), mail = get(doc, text("email"));
        if (!id || !mail || id->t != I64 || mail->t != STR) return false;
        u32 rid = at.size();
        at.push_back(docs.size());
        put(docs, doc);
        id_key(load<u64>(id->v.data()));
        put_be32(key, rid);
        ids.insert(key);
        mail_key(mail->v.subspan(4, mail->v.size() - 5));
        put_be32(key, rid);
        mails.insert(key);
        return true;
    }
    // The document of the first entry of the tree that begins with the key.
    Slice find(const Tree &t, Bytes &k) const {
        Pos p = t.seek(key);
        if (!t.read(p, k) || k.size() != key.size() + 4 || memcmp(k.data(), key.data(), key.size())) return {};
        const u8 *from = docs.data() + at[t.rid_at(p)];
        return {from, rd32(from)};
    }
};
inline void put_le32(Bytes &v, u32 x) { put(v, {reinterpret_cast<u8 *>(&x), 4}); }

struct Conn {
    int fd;
    std::unique_ptr<u8[]> rx;
    size_t len = 0, cap = 0;
    ~Conn() { close(fd); }
};
// Answers all whole requests in rx.
inline void answer(Db &db, Conn &c, Bytes &tx, Bytes &k) {
    size_t at = 0;
    while (c.len - at >= 5) {
        const u8 *p = c.rx.get() + at;
        size_t len = rd32(p);
        if (c.len - at - 4 < len || !len) break;
        Slice body(p + 5, len - 1);
        if (p[4] == 'i') {
            bool ok = db.insert(body);
            put_le32(tx, ok);
            if (ok) tx.push_back(1);
        } else {
            bool id = p[4] == 'g';
            if (id) {
                check(body.size() >= 8, "a number");
                db.id_key(load<u64>(body.data()));
            } else db.mail_key(body);
            Slice doc = db.find(id ? db.ids : db.mails, k);
            put_le32(tx, doc.size());
            put(tx, doc);
        }
        at += 4 + len;
    }
    memmove(c.rx.get(), c.rx.get() + at, c.len - at);
    c.len -= at;
}
// Sockets wait: they are read only when something is there, and a client that sends one request at a time takes its answer.
inline void serve(u16 port) {
    Db db;
    int listener = socket(AF_INET, SOCK_STREAM, 0), one = 1, ep = epoll_create1(0);
    setsockopt(listener, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
    sockaddr_in a{};
    a.sin_family = AF_INET;
    a.sin_port = htons(port);
    check(!bind(listener, reinterpret_cast<sockaddr *>(&a), sizeof a) && !listen(listener, 1024), "listen");
    auto watch = [&](int fd, u64 token) {
        epoll_event e{};
        e.events = EPOLLIN;
        e.data.u64 = token;
        check(!epoll_ctl(ep, EPOLL_CTL_ADD, fd, &e), "epoll_ctl");
    };
    watch(listener, 0);
    std::vector<std::unique_ptr<Conn>> conns;
    Bytes tx, k;
    tx.reserve(65536);
    std::vector<epoll_event> events(512);
    for (;;) {
        int n = epoll_wait(ep, events.data(), 512, -1);
        for (int j = 0; j < n; j++) {
            size_t token = events[j].data.u64;
            if (!token) {
                int fd = accept(listener, nullptr, nullptr);
                check(fd >= 0, "accept");
                setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, sizeof one);
                watch(fd, conns.size() + 1);
                conns.push_back(std::make_unique<Conn>(fd));
                continue;
            }
            auto &c = conns[token - 1];
            if (!c) continue;
            if (c->cap - c->len < 65536) {
                size_t cap = std::max(c->cap * 2, c->len + 65536);
                auto more = std::make_unique_for_overwrite<u8[]>(cap);
                if (c->len) memcpy(more.get(), c->rx.get(), c->len);
                c->rx = std::move(more);
                c->cap = cap;
            }
            ssize_t got = read(c->fd, c->rx.get() + c->len, 65536);
            tx.clear();
            if (got > 0) {
                c->len += got;
                answer(db, *c, tx, k);
            }
            size_t sent = 0;
            while (got > 0 && sent < tx.size()) {
                ssize_t w = send(c->fd, tx.data() + sent, tx.size() - sent, MSG_NOSIGNAL);
                if (w <= 0) got = 0;
                else sent += w;
            }
            if (got <= 0) c.reset(); // closing takes it off the list
        }
    }
}
