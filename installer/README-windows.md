# KalkiDB for Windows

A small, fast database that speaks MongoDB's protocol: your MongoDB drivers, `mongosh` and `mongodump` work with it.

> **Experimental.** This has run under Wine, which imitates Windows, and never on a real Windows. Don't keep data in it that you have no copy of.
> For more than a trial, use the Linux download inside WSL 2, or Docker.

It needs 64-bit Windows 10 (version 1803) or later on an Intel or AMD processor. Nothing has to be installed.

1. Unpack all of the zip file into a folder that only you may open.
2. In that folder, open a terminal and run:

   ```
   .\kalkidb.exe --dbpath .\data
   ```

3. Connect to `mongodb://localhost:27017`, or open the dashboard at <http://localhost:28017>. `.\kalkidb.exe shell` in another terminal is a prompt like `mongosh`.

Ctrl+C stops it. If MongoDB has the port, add `--port 27018`.

**"Windows protected your PC"** may appear, because the program isn't signed. Before you choose *More info*, *Run anyway*, compare the checksum of
the zip file (`Get-FileHash <file>` in PowerShell) with `SHA256SUMS` on the release page.

[What is different on Windows, and what was tried](docs/windows.md): it doesn't run as a Windows service by itself, and `--compress` doesn't work yet.

KalkiDB is under the [Apache 2.0 license](LICENSE); `licenses` has those of what is in it.
