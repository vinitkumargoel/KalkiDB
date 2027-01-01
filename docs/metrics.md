# Metrics for Prometheus, and a health check

With `--metrics`, a port of its own answers [Prometheus](https://prometheus.io) at `/metrics` and load balancers at `/health`. It is off until you turn it on.

## Start it

1. Start the server with `--metrics`. By convention the port is 5000 above the database's:

   ```bash
   kalkidb --auth --metrics 32017
   ```

   This listens on the same machine only. For a Prometheus on another machine, write `--metrics 0.0.0.0:32017`. With `--tlsMode requireTLS` and a certificate, this port takes `https`.
2. Make a user for Prometheus who may see how the server is doing, and nothing else:

   ```js
   db.getSiblingDB("admin").createUser({ user: "prometheus", pwd: passwordPrompt(), roles: ["clusterMonitor"] })
   ```
3. Tell Prometheus, in its `prometheus.yml`:

   ```yaml
   scrape_configs:
     - job_name: kalkidb
       basic_auth:
         username: prometheus
         password_file: /etc/prometheus/kalkidb-password
       static_configs:
         - targets: ["localhost:32017"]
   ```

   With TLS, add `scheme: https`.

Behind a web server or a [tunnel](tunnels.md), name it with `--metricsProxy 127.0.0.1`, so that wrong passwords and limits by address count for who sends them.

Without `--auth`, only the machine itself gets the numbers, as `localhost`, and needs no password. In a replica set or a sharded cluster, give each server the option, and Prometheus all of the addresses.

Wrong passwords are slowed down as elsewhere: after ten of them within a minute, each further one for that user waits a second or two, and the right password too. Where more than a few wait, they are told to come back later (429).

## What is in it

`/metrics` explains each number itself. These are worth an alert:

| Number | Tell somebody when |
| --- | --- |
| `up` | it is 0: Prometheus can't reach the server |
| `kalkidb_disk_free_bytes / kalkidb_disk_size_bytes` | it is below 0.1 |
| `kalkidb_backup_ok` | it is 0. `kalkidb_backup_behind_seconds` says how old the backup's newest change is |
| `kalkidb_replica_member_up` | it is 0 for minutes |
| `kalkidb_replica_lag_seconds` | it keeps growing |
| `kalkidb_replica_data_old` | it is 1: this member hasn't had the newest data for a while. With `--auth` it then leaves out all other numbers, as it may not know who was dropped meanwhile |
| `kalkidb_blobs_damaged` | it isn't 0: a stored file can't be read any more |
| `kalkidb_connections / (kalkidb_connections + kalkidb_connections_available)` | it is over 0.8 |
| `kalkidb_certificate_expires_timestamp_seconds - time()` | it is below 14 days, 1209600 |

And these make useful charts:

```
sum by (type) (rate(kalkidb_operations_total[5m]))
rate(kalkidb_operation_seconds_total[5m]) / rate(kalkidb_operations_timed_total[5m])
rate(kalkidb_file_traffic_bytes_total[5m])
```

Numbers that end with `_total` count from the start of the server. `kalkidb_storage_bytes` and `kalkidb_blob_bytes` have the size of the files (`kind="files"`) and what of it is still in use (`kind="live"`).
Asking for the page isn't counted among the commands. No names of databases, collections, buckets, files, keys or users are in it, but the addresses of the members of a replica set are.

[Alerts](alerts.md) by email, Slack or webhook work without Prometheus.

## The health check

| Address | Answers 200 while |
| --- | --- |
| `/health` | the server can be used. Otherwise 503: it is about to stop, or this member of a replica set hasn't had the newest data for a while. `/health/ready` is the same |
| `/health/live` | the program runs at all. Restart it only when this one fails |

They need no sign-in and tell nothing else. A secondary is healthy too: MongoDB's drivers find the primary by themselves.

```yaml
# Kubernetes, with --metrics 0.0.0.0:32017
livenessProbe: { httpGet: { path: /health/live, port: 32017 } }
readinessProbe: { httpGet: { path: /health, port: 32017 } }
```
