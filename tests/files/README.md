# Tests of file storage

What [files.md](../../docs/files.md) promises, tried from outside: over S3's protocol, on servers that each test starts itself.

```bash
pip install boto3 pymongo zstandard                                  # and awscli and s3cmd, for tools.py
cargo build --features tiny-segments                       # small volumes, so that they fill up, get cleaned and go within seconds
python3 tests/files/run.py target/debug/kalkidb            # all, several at a time; --long takes an hour instead of minutes
python3 tests/files/run.py target/debug/kalkidb crash      # one of them
KALKIDB=target/debug/kalkidb python3 tests/files/crash.py 600 17     # directly, here 600 seconds with the seed 17
KALKIDB_OPTIONS=--compress python3 tests/files/run.py target/debug/kalkidb   # all of them with an option for each server
KALKIDB_DRIVES=4 python3 tests/files/run.py target/debug/kalkidb             # the files of each server on four drives. backup, counts, damage, mend and open then fail, as they look into the volumes of the data folder. With KALKIDB_LOST=1 too, one of the four is lost as soon as a server runs
```

| Test | What it does |
| --- | --- |
| `basic.py` | storing, reading, replacing and deleting, and a kill |
| `objects.py` | parts of files, conditions, headers, copies, many deletes, and writes that the other members don't confirm |
| `pictures.py` | JPG and PDF files with `--compress`: whole, in parts, from the middle, copied, replaced, deleted, by a link, after kills and starts, and what PDFs share is stored once. Takes a folder with your own files |
| `uploads.py` | uploads in parts: any order, twice, given up, at once, 10,000 parts, kills |
| `honest.py` | every action and every parameter of S3 that boto3 knows is done or refused, never passed over in silence. Whoever adds one moves it from `REFUSED` to `DONE` there |
| `rename.py` | new names for files, with kills, among writers and readers, and on three members |
| `lists.py` | lists against a simple model, buckets that are deleted under uploads, settings, CORS. `--many 1000000` measures |
| `tags.py` | tags of files and buckets: limits, copies, links, rights, and changes while others store the same file |
| `cors_page.py` | a page in Chromium that reads and uploads from another address. Needs playwright |
| `signatures.py` | every kind of signature and checksum, right and wrong, by hand and by the programs |
| `forms.py` | uploads by forms with a signed policy, right, wrong and broken, by boto3, Amazon's kit for JavaScript and a real form in Chromium; buckets in the name of the host |
| `events.py` | programs that are told of new and deleted files: signatures, order, addresses that are refused, one that is away, kills, a full disk, another primary |
| `copies.py` | live copies of a bucket on another server: what is sent, S3's own setting, one that is away, kills on both sides, large files that break off, two that copy to each other, another primary. `MINIO=<its program>` copies to MinIO too |
| `select.py` | questions in SQL about CSV and JSON files, packed or not, against the same in Python; broken ones, limits, a reader who leaves |
| `functions.py` | programs that change files as they are read: what they get, what the reader gets, that nobody gets the unchanged file that way |
| `targets.py` | the same events sent to Kafka, Redis, PostgreSQL, RabbitMQ and a web address by S3's own setting: real servers of the test's own, with passwords, TLS, stops and kills. Needs those that it shall test, and `KAFKA` with the folder of one |
| `keys.py` | what keys may do, how they end, that nobody else changes `kalkidb_files`, and where a secret could show |
| `temporary.py` | keys that end by themselves, from lasting keys, from the tokens of a provider that the test plays, and by hand: never more than the parent, ended with it, on three members, with Amazon's and MinIO's programs |
| `gates.py` | limited keys, temporary keys, locked files, S3 Select, functions, live copies, SFTP, cheaper storage and jobs together: none of them is a way around another. And locks on three members whose primary dies or changes while keys try to delete what is locked |
| `rights.py` | what takes a key that manages the bucket, and what a user of the dashboard may open, also with two sign-ins at once |
| `access.py` | rights finer than a level: folders, single actions, policies with conditions, groups, a bucket's own policy, the same for people on the dashboard, for locks, SQL, forms and temporary keys, and keys that an older program made (`OLD=<program>`) |
| `sftp.py` | the door for SFTP: that it refuses what S3 refuses, how files are written, sessions that end, broken messages, crowds, and sftp, scp, psftp, lftp, rclone and sshfs. Needs paramiko; programs that are not there are left out |
| `counts.py` | files and bytes of each bucket against a model, limits with 16 senders at once, the newest requests, named damage, when keys were used, also on a secondary |
| `stream.py` | speed limits for slow lines, refusals while the sender still sends, connections that are kept |
| `open.py` | starts after stops, kills and damage, and `--repairTo` |
| `backup.py`, `backup_members.py` | `--backupTo` sends each byte once, also when killed, with a set and without. The part with S3 needs versitygw |
| `backup_takeover.py` | another member goes on with a backup: little is sent twice, changes are saved within seconds, nothing needed is deleted. All members are lost while files are on their way, and small disks don't fill with what was replaced (as root). `KALKIDB_BEFORE` names an older version to mix it with |
| `restore.py` | files come back as they were at any moment, from damaged backups too, and from copies by `createBackup` |
| `apart.py` | members that don't have the newest: replaced content goes on all of them, and one without a primary gives nothing out |
| `members.py` | three members, the primary killed again and again: every confirmed file is whole on each |
| `rules.py` | old files, versions and unfinished uploads go by the rules of their buckets, and nothing else does: with files that are replaced, rules that change, a clock that jumps, a new primary. `--many 1000000` measures |
| `tools.py` | aws cli, boto3, s3cmd, rclone and Amazon's kit for JavaScript with their default settings |
| `locks.py` | locked files: every request, and every way that could end a locked version before its time, with rules, a lock and a delete at once, a kill, and a clock that is set |
| `versions.py` | versions: every request, lists in pages, many writers of one file, and changes at random against a model, with kills and with a server that dies between any two writes |
| `versions_members.py` | the same on three members whose primary dies again and again, and after restores to earlier moments |
| `crash.py` | kills under all kinds of changes at once: confirmed files are whole, deleted ones gone, nothing is left over |
| `damage.py` | a single server whose volumes are damaged, cut short or gone: it starts, keeps the rest, and names what is lost |
| `mend.py` | damaged content is mended with that of other members while all is read and written, and the log names what nobody has whole |
| `powercut.py` | power cuts in the middle of all kinds of changes, once and in a row: what the disk was never told to keep is gone, and every confirmed file is whole. Linux |
| `failing.py` | system calls that fail one after another, while files come, while volumes are written anew, and at the start: refused is fine, lost is not. Needs strace |
| `drives.py` | `--filesOn`: drives that go, come back, are damaged, emptied, replaced, added and taken away, kills in the middle of uploads, backups, and drives that other servers lend. Locked versions stay through all of it. `drives.py damaged` runs one of them |
| `slowdisk.py` | a disk that takes 8 ms for each flush: many small uploads at once share them. Linux |
| `network.py` | three members with cuts, and with lines of 100 and of 10 Mbit/s. Needs root and iptables |
| `front.py` | behind nginx and Apache as files.md sets them up, with TLS of its own, and between members with TLS. Needs nginx and apache2 |
| `dump.py` | `mongodump` and `mongorestore` beside stored files. Needs MongoDB's tools |
| `clocks.py` | the clock of the machine jumps, back and ahead: files stay whole, nothing is swept too early. Linux |
| `odd.py` | 600 clients at once, thousands of buckets, very many files in one folder, the longest names. `odd.py 10000 1000000` measures |
| `together.py` | versions, tags, rules, forms, public files, websites, events, renames and domains in one bucket: the seams between them |
| `tiers.py` | old files move to cheaper storage and are read from there: to another KalkiDB, MinIO, Azurite and a stand-in for Google (`clouds.py`), with versions, a service that is away, kills between any two writes, backups and three members. Needs a debug build. `MINIO` and `AZURITE` name those programs |
| `jobs.py` | jobs that copy and delete many files: filters, rights that go meanwhile, folders, stops, kills, and as boto3 asks for them in S3 Batch Operations. Needs a debug build |
| `docs.py` | every command and every piece of code in files.md, as it stands there. One without a check here fails the test |
| `large.py` | 5 GB in one request and 6 GB in parts with `--long`: read from any place, copied, whole after a kill |
| `space.py` | the space of deleted files comes back and nothing else goes, with kills, on a full disk and on members. Needs a debug build with `tiny-segments` |
| `full_disk.py` | uploads are refused, all else goes on, and room comes back after deletes. Needs root |
| `hostile.py` | broken requests, wrong signatures, strange names, crowds of slow senders, random changes |
| `many.py`, `mix.py` | many small files, and the database beside uploads. They measure |

`server.py` starts and stops servers, `lab.py` has what several tests need, such as requests that a test signs itself. Every other `.py` file here is a test that `run.py` finds by itself: it ends with 0 if all is well and
with 3 if it can't run on this machine, and its last line says what it found.

Numbers of `many.py` and `mix.py` mean something only for a release build on a machine that does nothing else. `run.py` runs them alone, after all others.
