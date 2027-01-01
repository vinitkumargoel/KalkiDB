# Through Tailscale or a Cloudflare Tunnel

Both let other machines reach a server that has no open port. All of KalkiDB's services work through them: the database itself, the dashboard, the HTTP API, files over S3 and SFTP, AI agents, the numbers for
Prometheus, replica sets, and a [backup on another server](#a-backup-on-another-server).

| | Tailscale | Cloudflare Tunnel |
| --- | --- | --- |
| Good for | your own machines | web addresses for programs and people who don't have your network |
| The port for drivers, SFTP | as they are | each client needs `cloudflared access tcp`, or Cloudflare's WARP with a private route |
| Uploads | of any size | up to 100 MB in one request on the Free and Pro plans. Most S3 programs send larger files in parts by themselves |
| The address that the server sees | the client's own | the client's own for web requests, the tunnel's for the port for drivers and SFTP |

**For drivers, replica sets and backups take Tailscale if you can choose.**

The options `--proxy`, `--mcpProxy`, `--metricsProxy` and `--sftpProxy` came after version 0.1.71.

## Make the first user before the tunnel

A tunnel opens its connections on the server's own machine, so they look as if someone sat there. Start the server with its first user:

```bash
KALKIDB_ROOT_USERNAME=admin KALKIDB_ROOT_PASSWORD_FILE=/etc/kalkidb/password kalkidb --dbpath /data --auth
```

While there is no user, the server normally lets a connection from the same machine make the first one, as MongoDB does. It refuses that when it sees `tailscaled`, `cloudflared` or another program of that kind run beside
it, or when `--proxy` names an address of the machine, and its log says so. Where the system hides what others run, as with `hidepid` or `ProtectProc=invisible` in systemd, it refuses too. It can't see a program in another container or under another name, so don't rely on that alone.

- For a replica set, start the server once without `--replSet`, so that it gets its first user, and then with it.
- For a sharded cluster, set the two variables for a router: it makes the user on the config servers. `rs.initiate()` on a new config server or shard also counts as something that only the first user may do. So do that
  before the tunnel runs on that machine, or start that server the first time with `--setParameter enableLocalhostAuthBypass=true` while the tunnel has no way to its port.
- If nobody else can come in that way, `--setParameter enableLocalhostAuthBypass=true` brings the usual behaviour back.

## Tailscale

### With the machine's own address in the network

The simplest way, and the fastest. Let the server listen on the address that `tailscale ip -4` shows, beside its own:

```bash
kalkidb --dbpath /data --auth --bind_ip 127.0.0.1,100.101.102.103 \
  --dashboard 100.101.102.103:28017 --http 100.101.102.103:30017 --s3 100.101.102.103:31017 \
  --mcp 100.101.102.103:29017 --metrics 100.101.102.103:32017 --sftp 100.101.102.103:33017
```

The server sees the address of each client, so nothing else is to be set. Tailscale has to run before the database starts. Who may reach which port is for the access rules of your Tailscale network to say.

### With `tailscale serve`

It gives the web services a name and a certificate, and the server can stay on `127.0.0.1`:

```bash
tailscale serve --bg --https=443  http://127.0.0.1:28017     # the dashboard
tailscale serve --bg --https=8443 http://127.0.0.1:31017     # files over S3
tailscale serve --bg --tcp=27017 --proxy-protocol=2 tcp://127.0.0.1:27017
tailscale serve --bg --tcp=33017 --proxy-protocol=2 tcp://127.0.0.1:33017

kalkidb --dbpath /data --auth --dashboardProxy 127.0.0.1 --proxy 127.0.0.1 \
  --s3 31017 --s3Proxy 127.0.0.1 --sftp 33017 --sftpProxy 127.0.0.1
```

Without `--proxy-protocol=2`, all drivers seem to come from the same machine: limits by address don't work, and someone who guesses passwords holds up everyone else who signs in as the same user.

### With Docker Compose

Put [compose.yaml](../docker/compose.yaml) and [compose.tailscale.yaml](../docker/compose.tailscale.yaml) into one directory, with the password file that [docker.md](docker.md#start-it) describes. Make an auth key
in Tailscale's admin console and write it into the file `tailscale-key`. Then:

```bash
sudo chmod 400 tailscale-key && sudo chown root tailscale-key
docker compose -f compose.yaml -f compose.tailscale.yaml up -d --wait
```

The server is then `kalkidb` in your network, with every service on its usual port. Take out of `command:` what you don't need.

## Cloudflare Tunnel

[http.md](http.md#a-domain-through-a-cloudflare-tunnel) shows how to make a tunnel. Give each service a hostname of its own:

| Service | Service URL of the route | Option |
| --- | --- | --- |
| HTTP API | `http://localhost:30017` | `--http 30017 --httpProxy 127.0.0.1` |
| Files over S3 | `http://localhost:31017` | `--s3 31017 --s3Proxy 127.0.0.1` |
| Dashboard | `http://localhost:28017` | `--dashboardProxy 127.0.0.1` |
| AI agents | `http://localhost:29017` | `--mcp 29017 --mcpProxy 127.0.0.1` |
| Prometheus | `http://localhost:32017` | `--metrics 32017 --metricsProxy 127.0.0.1` |
| Drivers | `tcp://localhost:27017` | |
| SFTP | `tcp://localhost:33017` | `--sftp 33017` |

**Put [Cloudflare Access](http.md#a-second-lock) before the dashboard, AI agents, Prometheus, drivers and SFTP.** Each asks for a password or a key, but without Access everyone on the internet may try.

For drivers and SFTP, each client opens the way first:

```bash
cloudflared access tcp --hostname mongo.example.com --url localhost:27017 &
mongosh "mongodb://app@localhost:27017/shop?authSource=admin&directConnection=true" --password
```

`cloudflared` can't tell the server whose connection it passes on this way. So limits by address don't work there, and wrong passwords hold up others who sign in as the same user: Access keeps those who guess away. Don't name it with `--proxy` or
`--sftpProxy`: who comes through it could write a header of their own and say that they come from anywhere.

### Files over S3

- **Signatures:** Cloudflare replaces the header `Accept-Encoding`, which some programs sign, such as rclone. The server knows the values that programs for S3 send there, and accepts those.
- **Uploads:** a request can have 100 MB on the Free and Pro plans. Send larger files in parts of less than that.
- **Caching:** Cloudflare keeps pictures, films, PDFs and the like for two hours if nobody tells it otherwise. The server tells it not to, so a file that is deleted, replaced or closed is gone at once. To have files of a
  bucket that is open for everyone cached, store them with a header of their own, as `--cache-control "public, max-age=600"` of `aws s3 cp` does. They then stay that long after they are deleted. A rule of your domain that caches
  everything goes before what the server says.

### With Docker Compose

[http.md](http.md#with-docker-compose) has the steps. The service URLs there begin with `kalkidb` instead of `localhost`, as `http://kalkidb:31017`. All services are open to the tunnel's own network, and nobody outside reaches one that has no route.

## A backup on another server

Run a second KalkiDB with `--s3` on the other machine, reach it in one of the ways above, and make a bucket and [a key](files.md#start-it) there. Then, on the first:

```bash
export AWS_ENDPOINT_URL_S3=http://backup:31017                     # in a Tailscale network
export AWS_REGION=us-east-1 AWS_ACCESS_KEY_ID=… AWS_SECRET_ACCESS_KEY=…
kalkidb --dbpath /data --replSet rs0 --keyFile /etc/kalkidb/key --backupTo s3://backups/shop --backupKey /etc/kalkidb/backup.key
```

Through Cloudflare the address is `https://backup.example.com`. The backup sends parts of 8 MB, so the limit for uploads doesn't matter. Put Cloudflare Access before it, with a policy whose action is **Service Auth**, and give the server the token:

```bash
export CF_ACCESS_CLIENT_ID=….access CF_ACCESS_CLIENT_SECRET=…
```

Set the same variables where you run `kalkidb backup` and `kalkidb restore`.

When the way is cut, the database goes on, and the backup catches up later. `state` turns to `failing` at once if the other side says that it can't be reached, and within about a minute if nothing answers at all. [More about backups](backups.md)

## Replica sets

Members have to reach each other under the same names, so put all of them into one Tailscale network and use their names or addresses there in `rs.initiate()`. Through Cloudflare it works too, but each member needs `cloudflared access tcp` for
each of the others. [More about replica sets](high-availability.md)

## What was tried

In January 2027, with Tailscale 1.106 and `cloudflared` 2026.12, on one machine with separate networks: every service, large files, transactions, change streams, cut lines, failovers, and a backup that was restored. Cloudflare's own side was a
stand-in that does what its documentation says, so caching there, Access and WARP have not been tried on its real network.
