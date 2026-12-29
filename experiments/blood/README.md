# Would KalkiDB gain from Blood?

A trial of 29 December 2026 with [Blood](https://github.com/anomalyco/blood) 0.0.26 and Rust 1.100.1. Three parts of KalkiDB were ported and
measured against the original: the B+tree of the indexes (`src/btree.rs`), finding a field in a document (`get` in `src/bson.rs`) and
Snappy (`src/compress.rs`). **Result: no gain that comes from the language.** As a server the two are level. Blood's indexes take about 30% more memory.

## Results

Medians of five rounds in turns, each program in a container with 2 GB and 2 cores of a 4-core Xeon at 2.3 GHz. "Rust" is KalkiDB's code with
its build settings. "Rust, words" has one line of the B+tree's search changed. Rounds differ by up to about 30% in the index and field
rows, so differences below 10 to 15% there mean nothing.

| One million keys, 100,000 documents | Rust | Rust, words | Blood | Blood / Rust |
| --- | ---: | ---: | ---: | ---: |
| Index insert, numbers, M/s | 2.22 | 2.48 | 2.43 | 1.09x |
| Index search, numbers, M/s | 2.14 | 2.58 | 2.33 | 1.09x |
| Index search, texts, M/s | 1.95 | 2.28 | 2.08 | 1.07x |
| Index remove, numbers, M/s | 1.71 | 2.23 | 1.88 | 1.09x |
| Search and read 100, numbers, M/s | 0.88 | 0.98 | 0.80 | 0.91x |
| Insert in order, texts, M/s | 5.63 | 5.90 | 7.46 | 1.33x |
| Insert, slowest 1%, numbers, ns | 2,429 | 2,366 | 1,179 | 0.49x |
| Find the last field, M/s | 18.6 | 21.1 | 16.5 | 0.89x |
| Snappy, compress documents, MB/s | 479 | 499 | 493 | 1.03x |
| Snappy, expand documents, MB/s | 1,989 | 2,003 | 2,214 | 1.11x |
| Index memory, numbers, MB | 15.8 | 15.8 | 20.9 | 1.32x |
| Index memory, texts, MB | 18.3 | 18.3 | 23.4 | 1.27x |

| Behind a small server, 500,000 documents | Rust | Blood |
| --- | ---: | ---: |
| Bulk load, documents/s | 417,100 | 419,500 |
| Read by id, 64 connections, /s | 64,700 | 65,000 |
| Find by a second index, /s | 66,900 | 66,000 |
| Half reads, half inserts, /s | 60,900 | 63,800 |
| Insert, /s | 59,100 | 61,500 |
| Read by id, median and slowest 1%, ms | 0.99, 1.10 | 1.00, 1.09 |
| Read by id, 1 connection, median, µs | 31.2 | 30.9 |
| Server's CPU for a read, µs | 15.5 | 15.4 |
| Memory idle, MB | 2.1 | 1.9 |
| Memory with 500,000 documents, MB | 160.9 | 165.1 |
| Program, stripped, KB | 465 | 519 |
| Build after a change, s | 5.6 | 1.3 |

All rows, with how far the rounds differ: `python3 table.py results/parts.jsonl` (also `server.jsonl`, and `server-one.jsonl 2`).

## What explains them

- **Search in a node.** Ported as it stands, Blood searched at 0.6x Rust's speed ("blood-plain" in the results): its compiler inlined the
  comparison and chose a conditional move, which waits for memory at every step. With the comparison in a function of its own it became
  1.09x. Blood's library compares eight bytes at a time where Rust calls `memcmp`. **Doing the same in Rust ("words") gives 12 to 30% on
  inserts, searches and removals**, more than Blood does, for one changed line and a small function (`rust/src/main.rs`, `rust/build.rs`).
- **Memory.** `Vec.with_capacity` in Blood rounds up to sizes such as 1,024, 1,536 and 3,072 bytes. The Rust asks for exact sizes.
- **A silent copy.** `db.find(if a { db.ids } else { db.mails })` compiled, and copied the whole index at each request: 1,900 reads a second
  instead of 65,000. Neither `check` nor `lint` said so. Rust refuses the same line until it says `&`.
- **Checks.** Blood traps overflow and has no unsafe code here, at no cost that can be seen. KalkiDB's Rust has unsafe code in Snappy.
- Blood's own `snappy` package is about 2.3x as fast at compressing documents, and 1.4x at expanding, for output 0.5 to 1.5% larger.
  That is another algorithm, which Rust could have too.

## How far to trust this

- Both programs gave the same answers: 1 million random index operations on five kinds of keys, and the compressed bytes.
- Containers with limits are not two virtual machines: they share a kernel, and took turns on the same cores. The load came from the other two cores.
- The server is a small one written for this, with one thread, no disk, no log, no transactions and no MongoDB protocol. Threads and
  storage, where a database is hard, were not compared.
- Blood calls itself early pre-alpha: no compatibility before 1.0, known gaps in its ownership checker, unaudited TLS.

## Running it

```bash
export PATH=$HOME/.blood/bin:$PATH && mkdir -p /tmp/bench
(cd blood && blood build -o /tmp/bench/blood)
(cd rust && cargo build --release && cp target/release/kr /tmp/bench/rust && cp target/release/load /tmp/bench/load)
(cd rust && cargo build --release --features words --target-dir target/words && cp target/words/release/kr /tmp/bench/rust-words)
/tmp/bench/load docs /tmp/bench/docs.bin 100000
cat ../../docs/*.md ../../src/*.rs | head -c 6000000 > /tmp/bench/text.bin
python3 run.py parts 5 rust rust-words blood > results/parts.jsonl
python3 run.py server 5 rust blood > results/server.jsonl
/tmp/bench/blood fuzz 200000 | cmp - <(/tmp/bench/rust fuzz 200000)
```
