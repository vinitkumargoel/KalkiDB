# The dashboard

A web page that the server itself serves, at <http://localhost:28017>: 1000 above the database's port. It needs a browser from 2024 or
later, and also fits a phone. So far it has been tested in Chromium only.

| Screen | What it shows and does |
| --- | --- |
| Overview | how programs reach the server; operations, response times, requests for files, network, connections, processor and memory, each with its chart, live or for up to 30 days (requests for files only live); health: what needs an index, room on the disk, the backup, stored files, the replica set and sign-in; the largest databases and buckets; the busiest collections |
| Metrics | operations, response time, failed commands, network, processor, memory and connections, each with its peak or how it changed; the one you select is drawn large beside them. Choose a part of the time, and the slow queries and errors of that moment stand below the chart. Further down are charts of all else that the server counts, and the disk. [How to use it](#metrics) |
| Databases | the storage in use, and every database with its size and how often it was read and written. Each has a page of its own, `#databases/shop`, with its collections and with all of its indexes, also those that nothing has used for a day. The arrow beside a database shows its collections in the list. Here collections of all kinds (also time series, capped, clustered and views) and indexes are made, renamed, hidden and deleted, files imported and exported, and whole databases deleted. The forms show the same as a command for the shell; the one for an index also says which queries it helps, and whether another index does so already |
| Collections | documents as a table, a list (usual on a phone) or JSON: filter by conditions, by groups of them (any, all or none, also about one item of a list) with a count while one builds them, or by text, sort, choose columns, change a value with a double click or a whole document in the panel beside it, undo a change, look at all changes before saving, and put yours together with those that someone else made meanwhile; choose several to copy, change, export or delete; see how a query ran and what it read; update or delete all that a filter finds, with a form or as text, after it says how many and shows some of them before and after, and undo that for 10 seconds where it was up to 200 documents; search by words (any, all or a phrase) or for similar documents, also with a filter, where there is an index for it; import a JSON, JSON Lines or CSV file, and export everything that matches, however much it is; pipelines built of stages that are filled in as forms and can be dragged, switched off and looked behind, or written as text, which ask before they write into a collection; filters and pipelines saved under a name, per collection, in the browser; which fields 500 documents taken at random have, and how their values are spread; indexes, also those for [search and vector search](search.md); the rules that documents have to follow (a validator or $jsonSchema), with what they apply to and a count of stored documents that break them; sizes. Each collection and tab has its own address. On a secondary of a replica set documents can only be read. Deleting a collection or a database needs its name typed |
| Buckets | [stored files](files.md): all buckets, who may read them and what takes the space; how storage is doing, and what programs asked for; the keys of programs, and how they connect. Select a bucket for its folders and files, their older versions, links for others, and its settings |
| Event targets | [queues, databases and web addresses](event-targets.md) that are told when files change: how each is doing, a test, and a pause |
| Console | a shell like mongosh in the browser: [what it can do](#console) |
| Slow queries | the last 200 operations over 100 ms, or another limit: when each ran, what would save the most time, and for each query why it is slow, how the server runs it and [what it waited for](slow.md) |
| Logs | errors, slow queries and what the server said, of the last 15 minutes to 7 days, with a search, filters by kind, by part of the server and by any value in a line, what was written around a line, and [a file of a time frame](logs.md) |
| Alerts | who is told by email, Slack or webhook when something is wrong, what is looked at, how close each number is to its limit right now, and [what has happened](alerts.md) |
| Connections | which programs are connected, how many there were in the last minutes, and what runs now, with a way to stop it. A click on a program shows each of its connections |
| Users | who may do what in which database and with stored files, and what that comes to; passwords, which it can also make for you |
| Agents | AI agents: what waits for your approval; what each may see and change, its key, its limits, and [what it did and changed](mcp.md) |
| API keys | programs that [use the database over HTTP](http.md): what each may do, its limits, when it was last used and when it ends |
| Change log | [who changed what, and when](#change-log) |
| Replication | the members of a replica set, which of them is the primary, how far behind the others are, and how many may fail. On the primary, members are added, removed and set up, and another one is made primary, and each change says first what it does to the set; what would happen when some members fail can be tried out; a set can also be begun here |
| Sharding | at a router of a [sharded cluster](sharding.md): add and remove shards, turn the balancer on and off, shard a collection, with a sample of its documents saying how well a key would spread them, move a database, and zones; a page for each sharded collection with a map of its chunks, to move, split and merge them; how much data and which part of each collection every shard has |
| Backups | [the backup](backups.md) that is made all the time and the moments it can bring back, a button to back up now, copies in folders, [restoring](backups.md#restoring-into-a-running-server) into new databases, also just before something was deleted, comparing them with today's and putting back what is missing, and the commands of `mongodump` |
| Server | processor, memory and disk; which ports are open to whom; what to look at for its safety; a start command with other options, to copy; settings that change while it runs, and are [kept through restarts](#what-is-kept-through-a-restart); [the drives](drives.md) that stored files are spread over, and replacing one that has failed |

**Search**, or `Ctrl K` (`⌘ K` on a Mac), goes to any page, collection or bucket by a part of its name, and forgives a wrong letter. It also runs commands such as "New
collection", leads to a tab ("orders indexes"), shows a collection's size and last document before you open it, and finds a document in all collections by its `_id`.

**Connect** has the steps for a program, with this server's address and names filled in: for eight languages, the shell, backups, [HTTP](http.md), [files](files.md) and
[AI agents](mcp.md). A password that you type there stays in the browser. While the window is open, it says when a new connection or the first request arrives.

The button with the moon or the sun changes between light and dark; until it is used, the page follows the system. The menu at your name has
the same choice, and signs you out; its **Your account** has your password, two-step sign-in and this choice on one page. `Ctrl B` folds the sidebar. On a phone the most used pages are at the bottom, and all others under **Menu**.

## Console

The page **Console** runs the same language as [`kalkidb shell`](shell.md): `show dbs`, `use shop`, `db.orders.find({ paid: false })`, loops, variables and functions.
`Enter` runs a line, `Shift Enter` starts a new one, `Tab` completes names, and the arrows bring back earlier lines.
Each answer says how long it took, and can be copied. The panel at the right has the collections of the database, the lines you ran, and examples with your own
collection's name; selecting one puts it in the field. On a phone or a small tablet a button opens that panel, and keys for brackets and quotes stand under the field.

- **Rights:** every command runs as the user who has signed in, so the console can do what that user can do with a driver, and nothing more.
- **The machine is out of reach:** there is no `load()`, no environment, no `connect()` to another server and no signing in as another user.
- **Limits:** a line runs for up to 60 seconds, and **Stop** ends it. What a session keeps may take 128 MB, and an answer is cut at 512 KB. A session
  that is not used for 15 minutes is closed; up to 3 per user and 8 in all are open at a time.
- A server started with `--noscripting` has no console.

## Metrics

- **Choose a time:** live, the last 15 minutes, hour, 6 hours, day, 7 days or 30 days. Or drag over any chart, or on the strip with the last day (the last month, when a week or more is chosen): all charts then show that
  time. `Esc` or a double click goes back. On the strip, the arrow keys move the time and change its length.
- **Compare** draws the same length of time before as a dotted line. The arrows in the list of numbers compare the averages of the two.
- **Point at a chart** to read it, and the same moment in all others. With the keyboard, the arrow keys do that. A name in a legend shows its line alone,
  and the button at the right of a chart enlarges it and lists all its values.
- **Short spikes stay visible.** In a long time each point is the mean of several, and a pale band goes from the lowest to the highest of them.
- **A warning** appears when, in the worst minutes of the time that is shown, over 5% of the commands failed, the processor was over 85% busy, queries looked at over
  100 documents for each result, or over 80% of the connections were taken; and when the disk is over 90% full.
- The last hour is kept in steps of 5 seconds, the day in steps of a minute and 30 days in steps of 15 minutes. They are kept through restarts, in the
  file `dashboard-metrics` in the data folder (under 1 MB), and a time in which the server did not run stays a gap. "Download CSV" gives the numbers of the
  time that is shown.

## What is kept through a restart

What you change on the tab Settings of the page Server, and the limit of the page Slow queries, is saved in the file `dashboard-settings.bson` in the data
folder, and set again when the server starts. "Reset" beside a setting forgets it and brings back what the server started with.

- **The command line wins.** `--setParameter` and `--slowms` hold over what the dashboard saved; the tab says so beside the setting.
- **Only the dashboard's changes are saved.** `setParameter` from a program lasts until a restart, as with MongoDB.
- **Each server has its own.** In a replica set the members don't share them, and a [backup](backups.md) doesn't hold them or the metrics.

## Signing in

You sign in as a user of the database, and may do there what that user may do anywhere. There is no default password.

- **Without `--auth`** nobody signs in, as with MongoDB, so the dashboard answers only a browser on the same machine.
- **With `--auth`** and no users yet, the page asks for the first one. Only a browser on the same machine may answer.
- **In a container** or a script, name the first user in the environment. This turns on `--auth` as well:

  ```bash
  KALKIDB_ROOT_USERNAME=admin KALKIDB_ROOT_PASSWORD_FILE=/run/secrets/db kalkidb --dbpath /data
  ```

  `KALKIDB_ROOT_PASSWORD` takes the password itself. Once there are users, these change nothing.

A sign-in lasts 12 hours, and ends when the password changes, the user is dropped or the server restarts. After five wrong passwords for
one user, that address waits a minute before it can try this user again, and after thirty for any users, three are enough. After a hundred, all users who have not signed in there within a day share ten tries a second. A user who was made in another database than `admin` gives its name under "Another authentication database".

**Behind a web server or a tunnel,** all browsers seem to have its address. Name it with `--dashboardProxy 127.0.0.1`: then the server believes its headers
`X-Forwarded-For` and `X-Forwarded-Proto`, and nobody else's. Wrong passwords are then counted for the right address, and behind `https` the cookie is marked for it.
The web server has to send `X-Forwarded-For`, or pass on the name that the browser asked for: if it asks for `localhost` and says nothing of whom it asks for, strangers look like someone on this machine,
who may make the first user. Make that one [before the tunnel](tunnels.md#make-the-first-user-before-the-tunnel).

### Two-step sign-in

Each user can turn it on for themselves, on **Your account**, which the menu at the right of the bar on top opens. Signing in then takes the
password and a code from an authenticator app (Google Authenticator, 1Password and the like: TOTP, RFC 6238). Turning it on shows ten spare
codes, each good for one sign-in without the phone. It is off for everyone until they turn it on.

- **It protects the dashboard only.** Drivers and `mongosh` can't ask for a code, and sign in with the password alone, as before. So do [SFTP](sftp.md) and
  [`/metrics`](metrics.md), if a user signs in there and not a key.
- Turning it on signs the user out of all other browsers, which have not shown a code.
- **A lost phone and no spare code:** someone who may change that user's password turns it off, on the page Users or with
  `db.getSiblingDB("admin").runCommand({ twoStep: "bob", off: true })`. It can't be turned on from a program.
- Ten wrong codes, and the user has to wait 15 minutes.
- It is kept with the user, so every member of a replica set asks for it. A dump of the users does not carry it, and a server of a version
  without two-step sign-in drops it the next time it saves a user.
- A spare code is crossed out as it is used, which takes the primary of a replica set.

### Single sign-on

With OpenID Connect (Google, Microsoft, Okta, Auth0, Keycloak and others), the sign-in page gets a second button. It is off until these
are set in the server's environment, and needs `--auth`:

| Variable | What it is |
| --- | --- |
| `KALKIDB_SSO_ISSUER` | the provider's address, such as `https://accounts.google.com`. `https`, but for one on this machine |
| `KALKIDB_SSO_CLIENT_ID` | the id that the provider gave this application |
| `KALKIDB_SSO_CLIENT_SECRET`, or `…_FILE` | its secret, or a file that holds it |
| `KALKIDB_SSO_NAME` | what the button says after "Sign in with". Default: single sign-on |
| `KALKIDB_SSO_CLAIM` | which part of the provider's answer is the user's name. Default: `email`, which the provider has to say it has checked |
| `KALKIDB_SSO_AUDIENCE` | ids of other applications at the provider, with commas between them, whose tokens also give [a temporary key for files](files.md#temporary-keys) |
| `KALKIDB_SSO_REDIRECT` | the address to come back to, if it is not the one in the browser, as behind a proxy |

Register `https://<the dashboard>/sso/callback` with the provider as the redirect address. Signing in makes no users: create one first,
whose name is the person's email address, with the roles that they are to have. Without a password:

```js
db.getSiblingDB("$external").createUser({ user: "sam@example.com", roles: [{ role: "readWrite", db: "shop" }] })
```

A user of `admin` with that name works too, and keeps the password, if the name is the checked email address or the `sub` of the provider. With any
other `KALKIDB_SSO_CLAIM` only users of `$external` can sign in this way: people can change such names at many providers. Two-step sign-in is not asked for after single sign-on: the provider
has its own.

## Change log

The page **Change log** says who changed what, when, and from where. It takes the right `getLog`, which `clusterMonitor` and `root` have.
It is sorted by day, newest first. A search finds a user, an action or a collection, and two lists narrow it to one kind of change and to a span of time. A line opens
with all that was noted, and from there you see everything that the same user did, or that was done to the same collection. What is shown can be downloaded as CSV. The same
thing done several times in a row is one line.

- **Noted:** what a person changes on the dashboard, including documents and files; and from every program, the commands that change users,
  roles, collections, indexes, settings, query settings, certificates, drives, alerts, shards and the replica set, that make or end keys, that make or restore a
  backup, that end the sessions or connections of others, and that stop the server; and what programs change over S3 about a bucket itself, such as who may read it.
- **Not noted:** documents that programs write (that would double each write), files that programs store over S3, and what AI agents do,
  which [has a list of its own](mcp.md). Commands that fail change nothing and are not noted.
- Names of collections and users and the `_id` of a changed document are in it; values of documents and settings are not.
- It is kept in `changes/` in the data directory, at most 16 MB: the oldest go first. No command can change it. Backups don't take it, and in
  a replica set each member notes what was done through it.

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

## Buckets and files

The pages work with or without `--s3`. Only links need that option, and programs do.

- **Who may do what.** The page Users gives a user the right to see files, or to change them too, under "Bucket access". These are the roles
  `read` and `readWrite` on the database `kalkidb_files`, and hold for all buckets. Whoever may read or write every database, as `root`, needs
  neither. For less than that, the tab **Access** of the page Buckets gives users, keys and groups single buckets or folders, and says which of
  reading, uploading and deleting they may do there. Policies in S3's own form refuse things or set conditions, and "Check access" says whether
  a key or a user may do something. Someone with one folder sees only the way to it. Opening a bucket for everyone, or more of it, takes the right to manage that database, as `dbAdmin` on `kalkidb_files` or `root` has it.
  Files change only through this page and S3's protocol: nobody can write to `kalkidb_files` directly. Keys are for whoever may manage
  users.
- **The list of buckets** shows for each whether it is public, its files, size and limit, and whether it keeps versions or has rules. Its menu
  opens the settings, copies the address and deletes the bucket. "Create bucket" sets access, versioning, object lock and a limit at once.
  The settings of a bucket have an address too, as `#buckets/photos/settings`, and so has each tab.
- **The tab Monitoring** shows how much there is in all buckets, how much more the disk takes before uploads are refused, and what deleted files still
  hold. "Health" names damaged files, members of a replica set that lack content, a backup that is behind, uploads that never ended, and limits
  that are nearly reached, each with what to do. The pages Overview and Server show the worst of it too.
- **The tab Cheaper storage** has the services that old files can move to: Amazon S3 and what speaks its protocol, Google and Azure. Each is tried before
  it is kept. Which files move, and when, is a rule in the settings of a bucket. The list of files marks those that are there. It takes a user with
  the role `root` or `clusterAdmin`. [More about it](files.md#moving-old-files-to-cheaper-storage)
- **The tab Jobs** copies or deletes many files at once. It says how many files and bytes that is before it begins, goes on when the page is closed, and
  names each file that failed.
- **When a program can't upload,** look at "Recent requests" there: the last 200 with key, address, file and answer. Choose "Errors
  only" and select a request to read why. The server keeps this in memory only, so it begins anew with a restart. Names of files are in it; whoever
  may read `kalkidb_files` sees it.
- **In a replica set** the numbers and requests are those of the member that you look at. What the others lack, it asks them.
- **Looking around.** A bucket shows its folders and files as a list or as tiles. Select a file for a preview and its details beside the list (the large view has the files around it in a strip), or press
  `Space` for a large view, with the arrow keys leading to the next file. A right click, or the three dots, has all that can be done with a file.
  In a wide window the folders are also a tree at the side, which you can hide. Files can be dropped on a folder there.
  The address in the browser names the bucket and the folder, so it can be kept or sent to someone who may see them.
- **Finding.** By a part of the name, kind, size and time, in the whole bucket or in one folder, and sorted by name, size or time. "Include
  subfolders" lists all files below a folder; without it, a folder with many pages is sorted by size or time one page at a time. In the order of
  names, a search in a bucket with very many files stops after some seconds and goes on when you ask. In the order of size or time all files are
  looked at for every page, and after 10 seconds it says so and ends.
- **Changing.** Files and folders can be renamed, moved and copied, also to another bucket, or dragged onto a folder. Files that are there
  already stay, unless you say otherwise, and the page says which ones before you begin. "Undo" takes a move back if nothing was replaced, until you
  close its note. A folder is moved file by file, so one that is stopped halfway is in both places, and no file is lost. "Change details" is for the
  type, the headers, your own words and tags.
- **New folder** stores an empty file whose name ends with a slash, as the console of S3 does. The page doesn't list it, but programs see it.
- **Uploading** takes three files at a time, also whole folders that are dropped on the page. If files of the same names are there, you
  replace them, skip them or keep both, and the page says so if the files need more room than the bucket's limit leaves. It goes on
  while you look at other pages, but ends when the tab is closed. Files over 32 MB are sent in parts: when the line breaks, the page tries again,
  and later choosing the same file again goes on where it stopped. So a file can be much larger than 5 GB.
- **Downloading** several files or folders gives one zip, of up to 50,000 files. It is not made smaller, and is written while it is sent.
- **Older versions.** In a bucket that keeps versions, the panel of a file shows them: each can be looked at, downloaded, brought back and
  deleted. "Deleted files" shows what was deleted and brings it back.
- **[Locked files](files.md#locked-files).** In a bucket with object lock, the panel of a file and of each older version says until when it is locked and has
  the buttons to lock it, change the date and place a legal hold. To end a governance lock early, to change a hold and to set up a bucket's
  object lock takes a user who may manage `kalkidb_files`. Nobody can end a compliance lock early.
- **A stored file can't run a script in the dashboard.** PNG, JPEG, GIF, WebP, AVIF, BMP and ICO images are shown, sound and films are played, and
  PDFs open in a tab of their own. Of text, the first 256 KB are shown: JSON in
  colours, CSV as a table of up to 200 rows, and all else as it is, also web pages and SVG.
- **A link** lets whoever has it get one file, for 15 minutes to 7 days, or store one file under a name that you choose. It is signed with a key
  that you choose, and ends at once when that key is stopped, renewed or deleted.
- **Query,** beside a CSV or JSON file, asks it with [SQL](files.md#ask-a-file-with-sql) and shows the first 200 rows. It ends after 20 seconds.
- **The tab Functions** has the web services that [change files as they are read](files.md#change-a-file-as-it-is-read), for administrators. A link can go through one of them.
- **The tab Settings** of a bucket has all that holds for one bucket: its keys, whether anyone may read it, its policy, which websites may use it, versions, rules that
  delete old files or move them, a limit, tags, webhooks, queues and databases that are told of changes, copies on other servers with how far each is, and the button that deletes the bucket. Making a bucket public asks for its name, and
  takes a user who may manage `kalkidb_files`.
- **Incomplete uploads** are listed there with the key that began them, and can be aborted. The server does that by itself after 7 days if
  no rule says otherwise. A rule is shown as what happens to a file and after how many days. While you write one, the page
  says how many files it is for now and which of them go in its next run. Tags are not looked at in that count.

## Roles of your own

The page Users has a tab **Roles**. A role is a set of permissions on databases and collections: read, insert, update, delete, manage indexes,
and drop collections, each for a whole database or a single collection. A role can also include other roles. Give it to a user when you add
them, or with "Edit access". A user with a role on one collection sees that database and that collection, and no other.

These are the roles of MongoDB, so `db.getRoles()` in mongosh lists them, and roles that were made there show up here. What the form doesn't
edit, such as permissions on the server as a whole, is kept and can only be removed.

A new role can start as a copy of another one, with **Make a copy** in the menu of a role.

## Who can reach what

The third tab of the page Users answers the question the other way around: choose a database, or one of its collections, and see every user, API key and agent that
can read it, write to it or manage it. For users it is what the server itself works out from all of their roles, those inside other roles too, and the column **Through**
names the roles that it comes from. S3 keys, and access to single buckets, are not in it. It takes the rights to see other users and roles, which `root` has.

The forms for users, roles, keys and agents say at their end what comes of them, and for a change what is added and what is taken away, before anything is saved.

## What it costs

It adds 1% to the program and 1 to 2 MB of memory while in use, with a browser that unpacks its files itself, as all do. No library was added for it.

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
