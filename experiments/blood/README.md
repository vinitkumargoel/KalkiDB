# Would KalkiDB gain from Blood or C++?

A trial of 29 December 2026 with Rust 1.100.1, [Blood](https://github.com/anomalyco/blood) 0.0.26 and C++20 (Clang 18.1 and GCC 13.3). Three
parts of KalkiDB were ported and measured against the original: the B+tree of the indexes (`src/btree.rs`), finding a field in a document
(`get` in `src/bson.rs`) and Snappy (`src/compress.rs`). **Result: neither language is a reason for a rewrite.** Behind a server all are
level. Most of what the ports gain in the index, Rust gains too with one changed line, and then it is the fastest of all in searches and inserts.

## Results

Medians of rounds in turns, seven for the parts and six for the server, each program in a container with 2 GB and 2 cores of a 4-core Xeon at
2.3 GHz. "Rust" is KalkiDB's code with its build settings. "Words" has the search in a node compare eight bytes at a time. C++ is built by
Clang with `-O3`; GCC's figures are in the results and are much the same. The machine was not quiet: rounds of the index and field rows differ by
up to about 40%, so only large and repeated differences mean something there. Snappy's rows differ by up to 7%, memory by 1%.

| One million keys, 100,000 documents | Rust | Rust, words | Blood | C++ | C++, words |
| --- | ---: | ---: | ---: | ---: | ---: |
| Index insert, numbers, M/s | 2.16 | 2.53 | 2.38 | 2.08 | 2.31 |
| Index search, numbers, M/s | 1.93 | 2.52 | 2.19 | 1.97 | 2.46 |
| Index search, texts, M/s | 1.76 | 2.10 | 1.69 | 1.74 | 1.98 |
| Index remove, numbers, M/s | 1.77 | 2.21 | 1.71 | 1.67 | 2.06 |
| Search and read 100, numbers, M/s | 0.85 | 0.95 | 0.75 | 0.72 | 0.83 |
| Read all in order, numbers, M/s | 145 | 146 | 146 | 172 | 168 |
| Insert in order, texts, M/s | 5.58 | 5.57 | 7.38 | 5.29 | 5.23 |
| Insert, slowest 1%, numbers, ns | 2,495 | 2,360 | 1,391 | 2,740 | 2,527 |
| Find the last field, M/s | 15.1 | 16.4 | 13.0 | 14.1 | 12.8 |
| Snappy, compress documents, MB/s | 478 | 497 | 489 | 521 | 565 |
| Snappy, expand documents, MB/s | 1,992 | 1,992 | 2,194 | 2,404 | 2,113 |
| Index memory, numbers, MB | 15.9 | 15.8 | 20.9 | 15.9 | 15.9 |
| Index memory, texts, MB | 18.3 | 18.3 | 23.4 | 18.3 | 18.3 |

("Words" does not touch fields or Snappy. What differs there is noise and where the compiler happens to put the code.)

| Behind a small server, 500,000 documents | Rust | Rust, words | Blood | C++ |
| --- | ---: | ---: | ---: | ---: |
| Bulk load, documents/s | 396,000 | 401,700 | 388,900 | 343,800 |
| Read by id, 64 connections, /s | 67,300 | 68,800 | 64,300 | 66,300 |
| Find by a second index, /s | 64,100 | 64,600 | 65,700 | 66,900 |
| Half reads, half inserts, /s | 63,200 | 64,600 | 66,200 | 62,700 |
| Insert, /s | 63,800 | 61,500 | 63,100 | 57,800 |
| Read by id, median, ms | 0.96 | 0.94 | 1.00 | 1.00 |
| Read by id, slowest 1%, ms | 1.10 | 1.08 | 1.13 | 1.13 |
| Read by id, 1 connection, median, µs | 31.4 | | 31.1 | 31.4 |
| Server's CPU for a read, µs | 14.9 | 14.6 | 15.6 | 15.1 |
| Memory idle, MB | 2.3 | 2.4 | 2.1 | 1.9 |
| Memory with 500,000 documents, MB | 161 | 161 | 165 | 161 |
| Peak of the container, MB | 282 | 279 | 288 | 489 |
| Build after a change, s | 5.6 | | 1.3 | 2.5 |

Rounds of the server's speeds differ by up to 10%. All rows: `python3 table.py results/parts.jsonl` (also `server.jsonl 4`, and
`server-one.jsonl 2`, measured before the last fix to the C++ `read`). `parts-first.jsonl` is an earlier, quieter session without C++; it also has Rust
for newer processors ("rust-v3") and Blood before its search was tuned ("blood-plain").

## What explains them

- **Search in a node.** Ported as it stands, Blood searched at 0.6x Rust's speed ("blood-plain" in the results): its compiler inlined the
  comparison and chose a conditional move, which waits for memory at every step. With the comparison in a function of its own it became
  1.09x. Blood's library compares eight bytes at a time where Rust calls `memcmp`. **Doing the same in Rust ("words") gave 10 to 31% on
  inserts, searches and removals**, for one changed line and a small function (`rust/src/main.rs`, `rust/build.rs`).
- **C++.** Compiled plainly, it is Rust's equal in the index: both call `memcmp`, and most of the time goes to waiting for memory. Snappy is 9 to 21%
  faster on documents. Part of that is no bounds checks, and part that this port writes into a buffer of a fixed size where the Rust appends to a vector.
  `std::vector` cannot grow in place, as Rust's and Blood's can: it copies. That fits the slower bulk load (0.87x) and the peak of 489 MB. An
  allocator of our own would avoid it. The first port read keys at half the speed until `read` filled a buffer instead of inserting twice.
- **Memory.** `Vec.with_capacity` in Blood rounds up to sizes such as 1,024, 1,536 and 3,072 bytes. The Rust asks for exact sizes.
- **A silent copy.** `db.find(if a { db.ids } else { db.mails })` compiled, and copied the whole index at each request: 1,900 reads a second
  instead of 65,000. Neither `check` nor `lint` said so. Rust refuses the same line until it says `&`.
- **Checks.** Blood traps overflow and has no unsafe code here, at no cost that can be seen. KalkiDB's Rust has unsafe code in Snappy.
- Blood's own `snappy` package is about 2.3x as fast at compressing documents, and 1.4x at expanding, for output 0.5 to 1.5% larger.
  That is another algorithm, which Rust could have too.

## How far to trust this

- All programs gave the same answers: 1 million random index operations on five kinds of keys, and the compressed bytes.
  The C++ also ran a shorter set under the address and undefined behaviour sanitizers, without a finding.
- Containers with limits are not two virtual machines: they share a kernel, and took turns on the same cores. The load came from the other two cores.
- The server is a small one written for this, with one thread, no disk, no log, no transactions and no MongoDB protocol. Threads and
  storage, where a database is hard, were not compared.
- Blood calls itself early pre-alpha: no compatibility before 1.0, known gaps in its ownership checker, unaudited TLS.

## Running it

```bash
export PATH=$HOME/.blood/bin:$PATH && mkdir -p /tmp/bench
(cd blood && blood build -o /tmp/bench/blood)
for v in '' -DWORDS; do clang++ -std=c++20 -O3 -static-libstdc++ -static-libgcc $v cpp/main.cpp -o /tmp/bench/cpp${v:+-words}; done
(cd rust && cargo build --release && cp target/release/kr /tmp/bench/rust && cp target/release/load /tmp/bench/load)
(cd rust && cargo build --release --features words --target-dir target/words && cp target/words/release/kr /tmp/bench/rust-words)
/tmp/bench/load docs /tmp/bench/docs.bin 100000
cat ../../docs/*.md ../../src/*.rs | head -c 6000000 > /tmp/bench/text.bin
python3 run.py parts 7 rust rust-words blood cpp cpp-words > results/parts.jsonl
python3 run.py server 6 rust rust-words blood cpp > results/server.jsonl
/tmp/bench/blood fuzz 200000 | cmp - <(/tmp/bench/rust fuzz 200000)
```
