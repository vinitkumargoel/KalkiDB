# On Windows

The server can be built for 64-bit Windows 10 (version 1803) or later. This is new and **has never run on a real Windows**. It was built on Linux
and tried under [Wine](https://www.winehq.org), which stands in for Windows but is not the same: don't keep data there that you have
no copy of. On a computer with Windows, the safer way today is the Docker image, or the Linux build inside WSL.

A [release](https://github.com/vinitkumargoel/kalkidb/releases) has it as a zip file, and as the `.exe` alone. It isn't signed, so Windows may warn.

## Building it

`tools/package.sh windows` makes these files on Linux with Docker. By hand, on Linux, with [Rust](https://rustup.rs) and MinGW (`apt install gcc-mingw-w64-x86-64`):

```bash
rustup target add x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu
```

The result is the single file `target/x86_64-pc-windows-gnu/release/kalkidb.exe`. Nobody has tried to build it on Windows itself, or with Microsoft's compiler.

```
kalkidb.exe --dbpath C:\kalkidb
```

Ctrl+C ends it in good order, and so does the command `shutdown`.

## What is different

- `--compress` doesn't work yet, and a directory with compressed data files is refused. On Linux those of time series are compressed by themselves, unless the server is started with `--no-compress`.
- [Small changes in large documents](limits.md) write the whole document. A directory with such changes, made on Linux, is refused; `--repairTo` on Linux writes a copy without them.
- The [libraries](embedded.md) for use inside an application were not ported.
- It doesn't run as a Windows service by itself.
- With `--replSet` there are two processes. The first only waits for the second, which is the server, and starts it again when it has to start over. If the first ends, so does the second.
- Who may read the data and the key file is up to the rights of their folders. On Linux the server makes its files private and refuses a
  key file that others can read; here it does neither. Choose a folder that only its user may open.
- Every start reads and checks all data, as it does on Linux after a crash only ([more](limits.md)).
- Data files are up to 64 kB longer than their contents, and a full one keeps its 64 MB until the next start.

## When a write is on the disk

A write that asks for it (`j: true`) is confirmed after its part of the data file went through `FlushViewOfFile` and then
`FlushFileBuffers`, which also tells the disk to empty its own cache. Files that replace others are flushed again once they have their name.

## What was tried

On 29 December 2026, under Wine 9.0:

| | |
|---|---|
| Start, write, read, update, delete, index, aggregation, dashboard, backup, stop, Ctrl+C, restart | worked |
| Killed 90 times while clients wrote, 70 of them with very small data files | none of 188,389 confirmed writes was lost |
| A replica set of three, whose primary was killed again and again | writes went on after about 11 seconds, and no write that a majority had was lost |
| [`--backupTo`](backups.md) a directory, encrypted or not: list, verify, restore to the newest and to an earlier moment | worked |
| Columns, and indexes saved for a faster start: `tests/answers/columns.py` and `tests/disk/saved.py` | right answers |
| [Log files](logs.md): errors, a panic, a bad memory access, giving up, `kalkidb logs` | worked. When a thread's stack was at its end, only the thread's end was noted, and an `abort` shows as a run that was killed |
| Unit tests | 228 of 229 pass. The last one asks how many names a deleted file has, where Wine gives another answer |

**Not tried:** a real Windows, a power cut, a sharded cluster, TLS, backup to S3, `kalkidb shell`, data larger than memory, a bad disk, and how fast it is.
The comparison with MongoDB in [testing.md](testing.md) only ran on Linux.
