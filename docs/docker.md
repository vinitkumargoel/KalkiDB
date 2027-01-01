# KalkiDB in Docker

The image is `ghcr.io/vinitkumargoel/kalkidb`, for Linux on x86-64. It is 14 MB to download, and an idle server takes about 3 MB of memory.

| Tag | What you get |
| --- | --- |
| `0.1.71` | this version. Use this one in production, and change it when you decide to |
| `0.1` | the newest `0.1.x` |
| `latest` | the newest version |

Without the registry: each [release](https://github.com/vinitkumargoel/kalkidb/releases) has the image as a file, `kalkidb-<version>-docker-x86_64.tar.gz`. After `docker load -i <file>` its name is
`kalkidb:<version>`.

## Start it

Copy [docker/compose.yaml](../docker/compose.yaml) to the server and run this beside it:

```bash
openssl rand -hex 24 > kalkidb-password
sudo chown 65532 kalkidb-password && sudo chmod 400 kalkidb-password
docker compose up -d --wait
```

The server runs as user 65532, so that user has to be able to read the password file. The file is used at the first start only, to make the user
`admin`, who may do everything. Later changes to it do nothing: change the password in the dashboard or with `updateUser`.

Connect from the same machine:

```bash
sudo cat kalkidb-password                                 # to copy it
mongosh "mongodb://admin@localhost:27017" --password      # asks for it: on the command line, others on the machine could read it
```

An application in the same Compose project uses `mongodb://<user>:<password>@kalkidb:27017/<database>?authSource=admin`. Give it a user of its own:

```js
db.getSiblingDB("admin").createUser({ user: "app", pwd: passwordPrompt(), roles: [{ role: "readWrite", db: "shop" }] })
```

The dashboard is at <http://localhost:28017> on the server. From your own machine, use a tunnel: `ssh -L 28017:localhost:28017 <server>`.

### Without Compose

```bash
docker run -d --name kalkidb --restart unless-stopped --stop-timeout 60 \
  -p 127.0.0.1:27017:27017 -v kalkidb-data:/data --memory 1g \
  --read-only --cap-drop ALL --security-opt no-new-privileges \
  -e KALKIDB_ROOT_USERNAME=admin -e KALKIDB_ROOT_PASSWORD_FILE=/run/secrets/password \
  -v "$PWD/kalkidb-password:/run/secrets/password:ro" \
  ghcr.io/vinitkumargoel/kalkidb:0.1.71
```

## Settings

Put options of the server (`docker run --rm <image> --help` lists them) after the image's name, or in `command:`. The image always sets `--dbpath /data`, `--bind_ip 0.0.0.0`
and `--auth`. Don't repeat these: the server refuses an option that comes twice.

- **Data** is in `/data`. Always name a volume for it. A directory of the machine works too, after `chown 65532:65532`.
- **Memory:** the server goes by the container's limit. Documents stay on disk, in the system's cache, but [indexes must fit in memory](limits.md#data-and-memory).
  Give it 512 MB or more: with 128 MB, one very large insert after heavy queries could end the server in our tests.
- **With a single core**, leave `--threads` alone: with one thread, a disk that stands still for a moment silences the whole server. [small-servers.md](small-servers.md) tells what 1 core and 1 GB can do.
- **Ports:** Docker opens published ports past the machine's firewall (`ufw`). Keep `127.0.0.1:` in front of them unless other machines need the database, and then use TLS.
- **Without a first user** nobody can sign in, so set the two `KALKIDB_ROOT_` variables. If you forgot, make one with `docker exec -it kalkidb kalkidb shell admin` and
  `db.createUser({ user: "admin", pwd: passwordPrompt(), roles: ["root"] })`.

### TLS

Mount the files, readable for user 65532, and add:

```yaml
command: ["--tlsMode", "requireTLS", "--tlsCertificateKeyFile", "/run/secrets/server.pem", "--tlsCAFile", "/run/secrets/ca.pem", "--tlsAllowConnectionsWithoutCertificates"]
```

### A domain, and Cloudflare Workers

[http.md](http.md#with-docker-compose) puts a Cloudflare Tunnel beside the server with a second Compose file, and [tunnels.md](tunnels.md#with-docker-compose) does the same with Tailscale.

### Files, as with S3

Add `--s3 0.0.0.0:31017` to `command:` and `127.0.0.1:31017:31017` to the ports, then [make a key](files.md#start-it). The files lie in the same volume, `/data`, so give it the room.

For SFTP, add `--sftp 0.0.0.0:33017` and `127.0.0.1:33017:33017` in the same way. [More](sftp.md)

### Transactions and change streams

They need a replica set, if only of one member. Start the server once as above, so that it has its first user. Then make a key file:

```bash
openssl rand -base64 32 > kalkidb-key
sudo chown 65532 kalkidb-key && sudo chmod 400 kalkidb-key
```

Mount it like the password, add `--replSet rs0 --keyFile /run/secrets/kalkidb-key` to `command:`, run `docker compose up -d`, and then once in the [shell](shell.md), `docker exec -it kalkidb kalkidb shell -u admin`:

```js
rs.initiate({ _id: "rs0", members: [{ _id: 0, host: "kalkidb:27017" }] })
```

`host` is the name by which applications reach the server. From elsewhere, connect with `directConnection=true`.

## Look after it

- **Is it well?** `docker ps` says `healthy` when the server answers on the port of its `--port`, or else 27017. A server that hangs becomes `unhealthy` after about 90 seconds.
  A long start, with much data to check, shows as `starting`.
- **Restart it when it hangs.** Docker restarts a server that crashes, but only reports one that hangs. This line in root's `crontab -e` does the rest:

  ```
  * * * * * docker ps -q -f name=^kalkidb$ -f health=unhealthy | xargs -r docker restart -t 10
  ```
- **Look into it:** `docker exec -it kalkidb kalkidb shell -u admin` opens [a prompt](shell.md) and asks for the password.
- **Log:** `docker logs kalkidb`. Errors, crashes and slow queries are in files beside the data: `docker exec kalkidb kalkidb logs --dbpath /data --last 2h --out - > kalkidb.log` puts
  [those of a time frame](logs.md) into one, to send to someone.
- **Back up all the time:** mount a directory of another disk or machine, which user 65532 may write to, and add `--backupTo /backup` to the command. Or name [a bucket](backups.md#to-s3). [How it works and how to restore](backups.md#saving-all-the-time)
- **Back up by hand** while it runs. The name has to begin with `backup`:

  ```bash
  mongosh "<address>" --eval 'db.adminCommand({ createBackup: 1, backupDir: "/data/backup-monday" })'
  docker cp kalkidb:/data/backup-monday ./
  ```

  Take the copy to another machine, and then delete the one in the volume, which keeps old data on the disk:
  `docker run --rm -v kalkidb-data:/data busybox rm -r /data/backup-monday`. `mongodump` works too. [More about backups](backups.md)
- **Restore** into a new volume, and name that one in `compose.yaml`:

  ```bash
  docker run --rm -v kalkidb-restored:/data -v "$PWD/backup-monday:/from:ro" busybox sh -c 'cp -r /from/. /data/ && chown -R 65532:65532 /data'
  ```

- **Repairing and going back to a moment** are commands of the same program: `docker run --rm --entrypoint kalkidb -v kalkidb-data:/data <image> restore ...`
- **Update:** make a backup, change the version in `compose.yaml`, then `docker compose pull && docker compose up -d --wait`. The database was away for 2 seconds with
  300,000 documents. With millions it takes longer than other starts, 10 seconds instead of 3 with 3 million small ones, because a new version builds all indexes again.
  In a replica set of several members, change one at a time, the primary last, and wait until each is `SECONDARY` again.
- **Go back** by naming the old version again. If it can't read what the newer one has written, it says so in `docker logs`, does not start and
  leaves the data as it is. Then name the newer version again, or restore the backup, which lacks everything written since.
  [More about this](limits.md#data-and-memory)

## Known faults

- **One delete of about 300,000 `_id`s** can stop a server of 512 MB whose indexes are at their limit. Give it 1 GB, and delete in smaller pieces.
- **In a sharded cluster**, config servers restored from a backup that is older than their shards give wrong answers without a warning. [recovery.md](recovery.md#backups) says how to back up a cluster.

**Don't use older versions.** They have security weaknesses that this one does not, and `0.1.0` could freeze for good. [SECURITY.md](../SECURITY.md) says which versions get fixes.

## What is in it, and why

- **Base:** [distroless](https://github.com/GoogleContainerTools/distroless) Debian 13 with glibc, time zones and certificate authorities. Without a shell or package manager there is little
  to attack and to update. A static program in an empty image would be 8 MB smaller, but the server uses glibc's settings for its memory, and glibc can't look up host names well in static programs.
- **User:** never root, and it needs no capability and no writable file system but `/data`.
- **Health check:** a program of our own ([docker/health.rs](../docker/health.rs)), since the image has no `sh` to run a check with. It sends the first step of a sign-in, for which the
  server has to look into its data. With `--tlsMode requireTLS` it only sees whether the server still takes connections.
- **Fixed base images:** the Dockerfile names them by digest, so that a build can be repeated. Dependabot proposes newer ones each month.
- **Tuned for common work:** the build runs the server under a load of reads, queries, inserts and updates ([tools/train.rs](../tools/train.rs)) and has the compiler
  lay the program out for what it counted. `tools/tuned.sh` makes the same program without Docker, as `target/tuned/kalkidb`. It takes about three times as long as `cargo build --release`.
  Inserts, updates and indexed queries came out 11 to 14% faster, reads by `_id` 4%.
- **Published images** say with `--version` which commit they were built from. They carry a record of the build, and from `0.1.72` on also a list of their parts (SBOM):
  `docker buildx imagetools inspect ghcr.io/vinitkumargoel/kalkidb:0.1.71 --format '{{json .Provenance}}'`.

There is no published ARM image. The Dockerfile can build one on an ARM machine, which we have not tried on a real one.

## Make a new version

1. Try the way there and back with the version before, `python3 tests/disk/upgrade.py <old binary> <new binary>`. The binary is in the image:
   `docker cp $(docker create <image>):/usr/bin/kalkidb old`.
2. Keep what the new version writes, for all later ones to be tested with: `python3 tests/disk/upgrade.py --make <new binary> tests/disk/versions/0.1.72.tar.xz`.
3. Set `version` in `Cargo.toml`, in the libraries and packages, and in the image names of this page and `docker/compose.yaml` (`python3 tests/security/release.py` finds what was missed), run `cargo build` so that `Cargo.lock` follows, and merge all that into `main`.
4. Tag the commit: `git tag v0.1.72 && git push origin v0.1.72`.

Nothing builds or publishes the image by itself, so build and test it on that commit:

```bash
docker build --build-arg KALKIDB_COMMIT=$(git rev-parse --short=10 HEAD) -t kalkidb:test .   # --version names the commit
python3 tests/programs/image.py kalkidb:test      # needs pip install pymongo; as root, because it gives a file to user 65532
```

If the test passes, publish it. This needs `docker login ghcr.io` with a token that has `write:packages`:

```bash
docker buildx build --push --provenance=true --sbom=true --build-arg KALKIDB_COMMIT=$(git rev-parse --short=10 HEAD) \
  -t ghcr.io/vinitkumargoel/kalkidb:0.1.72 -t ghcr.io/vinitkumargoel/kalkidb:0.1 -t ghcr.io/vinitkumargoel/kalkidb:latest .
```

The downloads for use without Docker come from the same commit. This takes an x86-64 machine, `apt install zip rpm`, one to two hours, and `pip install pymongo` for the checks:

```bash
tools/package.sh all                                               # into target/packages, with their checksums
python3 installer/check.py target/packages/kalkidb-0.1.72-linux-x86_64.tar.gz          # on 16 Linux systems, 6 to 10 seconds each
python3 installer/check.py target/packages/kalkidb-0.1.72-linux-x86_64-alpine.tar.gz
installer/check-package.sh target/packages/kalkidb-0.1.72-linux-x86_64.deb ubuntu:18.04 debian:13
installer/check-package.sh target/packages/kalkidb-0.1.72-linux-x86_64.rpm fedora:45 rockylinux/rockylinux:9 redhat/ubi9-init
```

Try `kalkidb.exe` with Wine. Then make the new version public:

1. Make a release of the tag on GitHub, and attach all files in `target/packages`. Its notes name the image as `docker pull ghcr.io/vinitkumargoel/kalkidb:0.1.72`, with `docker load` of the attached file for use without the registry, and link to the guide on [kalkidb.com](https://kalkidb.com).
2. See that the image opens without signing in: `docker logout ghcr.io && docker pull ghcr.io/vinitkumargoel/kalkidb:0.1.72`.
3. [Put the website online](../website/README.md#put-it-online) from the same commit. A merge into `main` doesn't do that.
