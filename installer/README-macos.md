# KalkiDB for macOS

A small, fast database that speaks MongoDB's protocol: your MongoDB drivers, `mongosh` and `mongodump` work with it.

> **Experimental.** This has hardly been tried on a real Mac. The build for Apple silicon answered the guide's examples on one Mac, and the Intel build
> was only tried in Darling, which imitates macOS. Don't keep data in it that you have no copy of. For more than a trial, use Docker.

It needs macOS 14.4 or later. `macos-aarch64` is for Apple silicon (M1 and later), `macos-x86_64` for Intel. Nothing has to be installed. In this directory:

```bash
xattr -d com.apple.quarantine kalkidb    # once: Apple doesn't know who made the program, so macOS would refuse it
./kalkidb --dbpath ./data
```

Before the first line, compare the download (`shasum -a 256 <file>`) with `SHA256SUMS` on the release page.

Connect to `mongodb://localhost:27017`, or open the dashboard at <http://localhost:28017>. `./kalkidb shell` in another terminal is a prompt like
`mongosh`. Ctrl+C stops it. If MongoDB has the port, add `--port 27018`.

[What is different on macOS, and what was tried](docs/macos.md): it doesn't install itself as a service, and `--compress` doesn't work yet.

KalkiDB is under the [Apache 2.0 license](LICENSE); `licenses` has those of what is in it.
