# Running KalkiDB safely

What a server needs before other machines may reach it, the most important first.

## In short

1. Leave it on `127.0.0.1`, or start it with `--auth`. It refuses other addresses without one of the two.
2. Make the first user at once, from the same machine, and before a [tunnel](tunnels.md#make-the-first-user-before-the-tunnel) leads there.
3. Give each application a user of its own, with rights for its own database only.
4. Turn on TLS as soon as connections leave the machine.
5. Let only the machines that need it reach its ports.
6. Keep encrypted backups elsewhere, and update when there is a new version.

## Users

- **Sign-in is off by default**, as in MongoDB, so every program and user on the machine can read and change everything. `--auth` turns it on.
- **The first user:** while there is none, a connection from the same machine may make one, and nothing else. That ends with the first user. `KALKIDB_ROOT_USERNAME` with
  `KALKIDB_ROOT_PASSWORD_FILE` does it at the start. Beside Tailscale, `cloudflared` and the like it is the only way, as what they bring in looks like a connection from the same machine. If they are misspelled, incomplete or empty, a server without users doesn't start; one that has users says so in its log and goes on.
- **Few rights:** `{ role: "readWrite", db: "shop" }` is enough for most applications. `root` is for people. Whoever has `userAdmin` on `admin`, or `userAdminAnyDatabase`,
  can give themselves everything.
- **Wrong passwords** are slowed down: after 10 for a name from one address within a minute, or 2 when the address has sent many for other names, each further one waits for 1 to 2 seconds before it is looked at. An address that sends very many for different names gets 10 tries a second for all that have not signed in there within a day. That stops guessing, but not a password that others know, so
  use long random ones (`openssl rand -hex 24`).
- **Passwords don't belong on a command line**, where others on the machine can read them. The tools ask, or take `--passwordFile`. The server takes files too: `KALKIDB_ROOT_PASSWORD_FILE`,
  `--tlsCertificateKeyFilePasswordFile` and `--tlsClusterPasswordFile`.

## The network

- **Addresses:** `--bind_ip 0.0.0.0` listens on all. Without `--auth` the server refuses it. `--noAuth` insists, for a network that only you can reach.
- **Firewall:** let only your applications' machines reach port 27017, and nobody the dashboard's 28017: use a tunnel, `ssh -L 28017:localhost:28017 <server>`. Docker opens published ports past
  the machine's firewall, so keep `127.0.0.1:` in front of them.
- **TLS:** `--tlsMode requireTLS --tlsCertificateKeyFile <file> --tlsCAFile <file>`. Without it, passwords are never sent as they are, but whoever is in between reads the data and can act
  in the name of who is signed in. `preferTLS` and `allowTLS` still take plain connections. Clients have to check the certificate: `--tlsAllowInvalidCertificates` gives up most of what TLS is for.
- **The file of authorities** (`--tlsCAFile`, `--tlsClusterCAFile`) counts as with OpenSSL: one that has signed its own certificate is trusted, any other only helps to find the way to one. So give the whole
  chain, up to the one that has signed itself: a file without that one is refused. An authority lets nobody in once it has expired, or when it may not sign certificates (`CA:TRUE`, and `keyCertSign` if it has a key
  usage). With `--tlsCRLFile` each authority on the way needs its list in that file, the uppermost included. What is missing is in the log at the start and after `rotateCertificates`, as are authorities that end soon.
  What is signed by a key that is too short (RSA below 2048 bits) counts as not signed, and the log says so. If an authority may only sign for certain names (`nameConstraints`), it may not sign for others. Three things that OpenSSL takes let nobody in here: more than 6 authorities between a certificate and the uppermost, policies that are marked critical, and a limit to certain directory or mail names (one that excludes some works).
  A list that is only for some certificates (by its distribution point, or for reasons that it names) counts for those alone.
  Up to version 0.1.71 more was let through. So look at these files before you update the members of a set, and read the log of the first new one before you go on to the next.
- **Certificates of clients:** a server with a `--tlsCAFile` asks each client for one, unless `--tlsAllowConnectionsWithoutCertificates` is there. The dashboard can't ask for it, so it needs `--auth` as well.
  Nor do the other doors (`--http`, `--s3`, `--mcp`, `--metrics`, `--sftp`): there a password or a key is enough, and the server says so when it starts.
- **Stored files:** the port of `--s3` answers nobody without a key or a signed link, but for files that you [open for everyone](files.md#files-for-everyone). Give each application a key for its own bucket, or for [one folder with only what it does](files.md#folders-single-actions-and-conditions), and use TLS here too: whoever reads a signed link on its way can use it until it ends.
  [More about keys](files.md#keys-from-a-script)
- **Files over SFTP:** the port of `--sftp` takes the same keys as `--s3`, and users with their password, who may do no more there than elsewhere. It gives no shell. The file `sftp_host_key` in the data folder is what programs know the server by, so keep it to yourself.
  [More](sftp.md)
- **Prometheus:** the numbers at `--metrics` need a user with the role `clusterMonitor`. Its password comes with every request, so use TLS when Prometheus is on another machine. `/health` answers everyone, with nothing but yes or no.
  [More](metrics.md)
- **Web addresses that are told of new files, and cheaper storage for old ones,** can't lead to this machine or into a private network, unless `--fileEventsTo` names them. Name single addresses, not whole networks: who may set them could look around there.
  The same holds for [event targets](event-targets.md), such as Kafka and PostgreSQL. A password goes to them over TLS, or without it only to addresses that are named there.
- **Copies of buckets on other servers** have the same limit, with `--bucketCopiesTo`. Give a copy a key of the other server that may only use that one bucket.
- **Services that change files as they are read** get those files, so only an administrator can say where they are, and the same rule holds for their addresses. [More about them](files.md#change-a-file-as-it-is-read)

- **Tailscale and Cloudflare Tunnel** need no open port. [How to set them up](tunnels.md), and what the server has to know of them.

## Replica sets and clusters

- **The key file** makes a server a member, which may do everything. Use a long random one (`openssl rand -base64 756`), the same for all members, that only the server's user can read.
- **Members talk in plain text without TLS**, also about new passwords' traces and all data. Between machines use TLS with `--tlsClusterFile`.
- **Shards and config servers** are for routers only. Let applications reach the routers and nothing else. A user who writes to a shard directly needs the right `issueDirectShardOperations`.

## Files

- **The data directory** is not encrypted. Put it on an encrypted disk if someone could take the disk. Only the server's user can read it.
  It also holds the secrets of `--s3` keys as they are, because S3's signatures need them.
- **Backups** are encrypted with `--backupKey <file>`. Keep a copy of that file elsewhere: without it, a backup is worth nothing.
- **Keys and passwords in files:** the server says so when others on the machine can read one, and refuses a key file (`--keyFile`) like that. `chmod 400` helps.
- **The log** shows the shape of slow queries without the values in them, and never passwords. The profiler (`system.profile`) keeps whole queries, so give few people the right to read it.

- **After somebody has misused an account or a key,** look through what it may have left behind, because that goes on without it: file jobs of a user, copies of buckets, event targets, functions,
  rules that delete files, and backups.

## Scripts

`$where`, `$function`, `$accumulator` and `mapReduce` run JavaScript of clients in the server, with limits on its time and memory and no way to files or the network. If your applications don't use
them, `--noscripting` takes away the largest thing there is to attack.

## The service on Linux

The packages run the server as its own user, who may not change the system, see other users' files or become root. Ports below 1024 don't work for it. After a crash there is
no copy of the server's memory on the disk, as it would have data and keys in it. `prlimit --core=unlimited --pid` allows one again, if you look for a fault and the service's own limit does.
`systemd-analyze security kalkidb` shows what it may do.

[Reporting a weakness](../SECURITY.md) · [What differs from MongoDB](limits.md) · [After a disaster](recovery.md)
