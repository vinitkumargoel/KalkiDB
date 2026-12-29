# On Windows

The server can be built for 64-bit Windows 10 (version 1803) or later. This is new and **has never run on a real Windows**. It was built on Linux
and tried under [Wine](https://www.winehq.org), which stands in for Windows but is not the same: don't keep data there that you have
no copy of. On a computer with Windows, the safer way today is the Docker image, or the Linux build inside WSL.

## Building it

On Linux, with [Rust](https://rustup.rs) and MinGW (`apt install gcc-mingw-w64-x86-64`):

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

- `--compress` doesn't work yet, and a directory with compressed data files is refused.
- The [libraries](embedded.md) for use inside an application were not ported.
- It doesn't run as a Windows service by itself.
- Who may read the data and the key file is up to the rights of their folders. On Linux the server makes its files private and refuses a
  key file that others can read; here it does neither. Choose a folder that only its user may open.
- Data files are up to 64 kB longer than their contents, and a full one keeps its 64 MB until the next start.

## When a write is on the disk

A write that asks for it (`j: true`) is confirmed after its part of the data file went through `FlushViewOfFile` and then
`FlushFileBuffers`, which also tells the disk to empty its own cache. Files that replace others are flushed again once they have their name.

## What was tried

On 29 December 2026, under Wine 9.0:

| | |
|---|---|
| Start, write, read, update, delete, index, aggregation, dashboard, backup, stop, restart | worked |
| Killed 59 times while six clients wrote | none of 164,212 confirmed writes was lost |
| [Log files](logs.md): errors, a panic, a bad memory access, giving up, `kalkidb logs` | worked. When a thread's stack was at its end, only the thread's end was noted, and an `abort` shows as a run that was killed |
| Unit tests | 208 of 209 pass. The last one asks how many names a deleted file has, where Wine gives another answer |

**Not tried:** a real Windows, [the shell](shell.md), a power cut, a replica set, a sharded cluster, TLS, data larger than memory, a bad disk, and how fast it is.
The comparison with MongoDB in [testing.md](testing.md) only ran on Linux.
