# a11-net: general helpers
- work::machine() src/work.rs:490 - memory of machine or container
- work::free() src/work.rs:524 - memory left now; work::fits() :513 - room for n bytes
- work::more/spend/look/check src/work.rs:325,331,335,376 - time limit / kill / budget checks in loops
- work::aside() src/work.rs:282 - finish something although the command is stopped
- work::Mem src/work.rs:682 - counted memory of a command part; work::room/holds :482,486 - size limits
- net::STACK src/net.rs:28 - stack size for command threads; net::Vital :202 - end process if a thread panics
- net::trim() src/net.rs:669 - malloc_trim; net::would_block :675 (private)
- crew::quiet() src/crew.rs:104 - start threads with signals blocked; crew::run :125 - parallel ordered slices
- lock::Lock src/lock.rs:31 - rw lock with time limit; lock::Mutex :350 - std Mutex that ignores poison after failure
- spare::room/put src/spare.rs:18,44 - reuse large buffers
- waits::wait/work src/waits.rs:168,370 - account waits and server work
- tls::dial src/tls.rs:181 - encrypt outgoing connection; tls::der/oid :520,534 - private DER reader

# Private re-implementations seen
- poison-recover locking `lock().unwrap_or_else(|e| e.into_inner())`: web.rs:77 (`lock` fn), unread.rs:50, spare.rs:28/52/69, and many in server.rs, embed.rs, router.rs
- 16 << 20 stack: web.rs:51, embed.rs:24
- OP_MSG message building: web.rs:637, peer.rs:101, cmd.rs:748
- Session literal: net.rs:1584, web.rs:610, afar.rs:197, embed.rs:574
- "run a command to its end" loop (Later/flush/owes): web.rs:635, embed.rs:455
- listen on all addresses of a name: web.rs:88, net.rs:1626
