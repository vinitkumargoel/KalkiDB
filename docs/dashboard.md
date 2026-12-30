# The dashboard

A web page that the server itself serves, at <http://localhost:28017>: 1000 above the database's port. It needs a browser from 2024 or
later, and also fits a phone. So far it has been tested in Chromium only.

| Screen | What it shows and does |
| --- | --- |
| Overview | operations, response times, memory and connections, live or for the last hour or day; a warning when the backup falls behind |
| Collections | documents to find, add, change and delete; pipelines; indexes; sizes. Deleting a collection needs its name typed |
| Files | [stored files](files.md): buckets and folders, uploading, previews, links for others; how storage is doing, and what programs asked for; the keys of programs, and how they connect |
| Slow queries | the last 200 operations over 100 ms, or another limit, with how to make them faster and [what they waited for](slow.md) |
| Connections | which programs are connected, and what runs now, with a way to stop it |
| Users | users, roles and passwords |
| Agents | AI agents: what each may see and change, its key, its limits, what waits for your approval, and [what it did and changed](mcp.md) |
| API keys | programs that [use the database over HTTP](http.md): what each may do, its limits, and when it was last used |
| Replication | the members of a replica set and how far behind they are |
| Server | settings, disk, certificate, the log and [a file with that of a time frame](logs.md), whether [the backup](backups.md) gets everything, and the commands for one |

## Signing in

You sign in as a user of the database, and may do there what that user may do anywhere. There is no default password.

- **Without `--auth`** nobody signs in, as with MongoDB, so the dashboard answers only a browser on the same machine.
- **With `--auth`** and no users yet, the page asks for the first one. Only a browser on the same machine may answer.
- **In a container** or a script, name the first user in the environment. This turns on `--auth` as well:

  ```bash
  KALKIDB_ROOT_USERNAME=admin KALKIDB_ROOT_PASSWORD_FILE=/run/secrets/db kalkidb --dbpath /data
  ```

  `KALKIDB_ROOT_PASSWORD` takes the password itself. Once there are users, these change nothing.

A sign-in lasts 12 hours, and ends when the password changes, the user is dropped or the server restarts. After five wrong passwords, that
address waits a minute.

## From other machines

Opening it needs `--auth`; the server refuses to start otherwise:

```bash
kalkidb --auth --dashboard 0.0.0.0:28017
```

With `--tlsMode` and a certificate, the dashboard takes `https` too, and with `requireTLS` nothing else. Browsers need no certificate of
their own. Without one, passwords cross the network readable, so rather keep it on the machine and use a tunnel:
`ssh -L 28017:localhost:28017 <server>`.

`--dashboard off` turns it off. If the usual port is taken, the server starts without a dashboard and says so in its log; an address that you
gave has to work. Servers with `--shardsvr`, `--configsvr` or `--configdb` have no dashboard unless you give an address.

## Files

The page works with or without `--s3`. Only links need that option, and programs do.

- **Who may do what.** Whoever may read the database `kalkidb_files` sees files. Changing them takes the right to write in every database, as
  `root` and `readWriteAnyDatabase` have it. Keys are for whoever may manage users.
- **The tab Overview** shows how much there is in each bucket, how much more the disk takes before uploads are refused, and what deleted files still
  hold. "Is all well?" names damaged files, members of a replica set that lack content, a backup that is behind, uploads that never ended, and limits
  that are nearly reached, each with what to do. The pages Overview and Server show the worst of it too.
- **When a program can't upload,** look at "Requests of programs" there: the last 200 with key, address, file and answer. Choose "Only what did
  not work" and select a request to read why. The server keeps this in memory only, so it begins anew with a restart. Names of files are in it; whoever
  may read `kalkidb_files` sees it.
- **In a replica set** the numbers and requests are those of the member that you look at. What the others lack, it asks them.
- **Bucket settings** has all that holds for one bucket: its keys, whether anyone may read it, which websites may use it, versions, rules that delete old files, a limit, tags, and addresses that are told of changes. Making a
  bucket public asks for its name.
- **Uploads that have not ended** are listed there with the key that began them, and can be given up. The server does that by itself after 7 days if no rule says otherwise.
- **Uploading** takes files of up to 5 GB, three at a time, also whole folders that are dropped on the page. It goes on while you look at other
  pages, but ends when the tab is closed. Before files are replaced, the page asks.
- **A stored file can't run a script in the dashboard.** PNG, JPEG, GIF, WebP, AVIF, BMP and ICO images are shown, and PDFs open in a tab of their own.
  All else, web pages and SVG among it, can only be downloaded.
- **A link** lets whoever has it get one file for 15 minutes to 7 days. It is signed with a key that you choose, and ends at once when that key is
  stopped, renewed or deleted.

## What it costs

It adds 1% to the program and at most 400 KB of memory while in use. No library was added for it.

- The server keeps numbers for the last day, and the slow queries, in memory only. It keeps the slow ones with the dashboard off too. Each of these is cut to about 1 KB and can hold values that
  someone looked for; only users who may see running operations see them. Commands that carry passwords are left out.
- What the page asks for by itself is not counted in the numbers it shows.
- A page that is open asks once a second at most, and a hidden one not at all.
- A connection stays open for up to 5 seconds after an answer, so that the next request need not set one up again: over a network that
  is what takes longest, above all with `https`. At most four wait like this, in all, at 20 to 45 KB each, and none of them takes a place from
  a new one. It ends at once after an error, after an answer over 256 KB, and if another web server has passed the request on.

## Changing it

The pages are plain files in `src/doors/web/`. After a change, run `python3 tools/pack_web.py` and then `cargo build`. [DESIGN.md](../DESIGN.md)
says how they should look, and [testing.md](testing.md) how they are tested.
