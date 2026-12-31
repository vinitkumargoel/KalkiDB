# On macOS

The server can be built for macOS 14.4 or later, on Apple silicon and Intel. This is new and **has hardly been tried on a real Mac**. It was built on Linux.
The build for Apple silicon answered the guide's examples on one Mac. The Intel build was only tried under [Darling](https://www.darlinghq.org), which
stands in for macOS but is not the same. Don't keep data there that you have no copy of. On a Mac, the safer way today is the [Docker image](docker.md).

A [release](https://github.com/vinitkumargoel/kalkidb/releases) has a tar file for each. They aren't signed with a developer's certificate, so macOS refuses the
program until `xattr -d com.apple.quarantine kalkidb` was run on it once. `tools/package.sh macos-aarch64 macos-x86_64` makes these files on Linux with Docker.

## Building it

On the Mac, with [Rust](https://rustup.rs) and Apple's command line tools (`xcode-select --install`):

```bash
MACOSX_DEPLOYMENT_TARGET=14.4 cargo build --release
target/release/kalkidb --dbpath ~/kalkidb
```

Nobody has built it on a Mac yet. On Linux it was built with [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild), for
`aarch64-apple-darwin` and `x86_64-apple-darwin`. Before macOS 14.4 the program doesn't start: the system calls that its locks need are not there.

## What is different

- `--compress` doesn't work yet, and a directory with compressed data files is refused. On Linux those of time series are compressed by themselves, unless the server is started with `--no-compress`.
- [Small changes in large documents](limits.md) write the whole document. A directory with such changes, made on Linux, is refused; `--repairTo` on Linux writes a copy without them.
- The [libraries](embedded.md) for use inside an application compile, but nobody has tried them.
- macOS lets a program have 256 files open at first. The server raises that by itself as far as the system allows.
- It doesn't install itself as a service.

## When a write is on the disk

A write that asks for it (`j: true`) is confirmed after `F_FULLFSYNC`, which also tells the disk to empty its own cache. The plain `fsync` of macOS
doesn't do that. This is safer and slower: other databases may look faster on a Mac because they leave it out.

## What was tried

On 1 January 2027, with the program for Apple silicon from the 0.1.71 release, on a Mac with an M3 and macOS 27.4: it started as a replica set of one
server, and all 76 examples of the [guide](https://kalkidb.com/guide/introduction) that are for the shell ran without an error (`website/tools/check_guide.py`).
Some of them sign in and use files over S3. It was stopped normally each time, never killed.

On 29 December 2026, with the Intel build in Darling, which claims to be macOS 11.7. A small library for the tests stood in for what Darling lacks
or does wrong, such as the calls that came with macOS 14.4 and its event queue (kqueue).

| | |
|---|---|
| Start, write, read, update, delete, index, aggregation, validate, stop, restart | worked |
| Killed 531 times while clients wrote (`tests/disk/crash.py` without power cuts) | no confirmed write was lost |
| Unit tests | 233 of 235 pass. The other two read source files, which were not where they look there |
| `tests/bugs`, with replica sets and sharded clusters | 67 of 70 pass, 1 was skipped. One of the other two needs a library for Linux, and one follows links that lead elsewhere in Darling |

With 12 clients at once, writes stopped being confirmed now and then, until the server was started again. The thread that flushes was waiting inside
Darling's own code then, so this is probably not ours, but only a Mac can tell.

**Not tried:** the Intel build on a real Mac, kills and the test suites on Apple silicon, a power cut, TLS, data larger than memory, a full or bad disk, and how fast it is.
The comparison with MongoDB in [testing.md](testing.md) only ran on Linux.
