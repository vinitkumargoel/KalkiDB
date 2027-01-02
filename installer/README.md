# KalkiDB for Linux

A small, fast database that speaks MongoDB's protocol: your MongoDB drivers, `mongosh` and `mongodump` work with it.

> **Before you start:** nobody has run it in production yet, so use data you have a copy of. [Its limits](docs/limits.md)

## Try it

Nothing has to be installed. In this directory:

```bash
./kalkidb --dbpath ./data
```

It listens on `localhost:27017`, and its dashboard is at <http://localhost:28017>. Ctrl+C stops it. If MongoDB has the port, add `--port 27018`.
`./kalkidb shell` in another terminal is a prompt like `mongosh`.

## Install it as a service

The next step runs as root, so make sure first that the download is what was published. `SHA256SUMS` is beside it; put both into one directory:

```bash
sha256sum --check --ignore-missing SHA256SUMS     # has to say OK
```

Then, in the unpacked directory:

```bash
sudo ./install.sh
```

It then starts with the machine. The installer makes:

| | |
| --- | --- |
| Program | `/usr/local/bin/kalkidb` |
| Settings | `/etc/kalkidb/kalkidb.conf` |
| Data | `/var/lib/kalkidb`, which only the new user `kalkidb` can read |
| Service | `kalkidb`, for systemd or OpenRC |
| Documentation | `/usr/local/share/kalkidb` |

| To | Run (systemd) | On Alpine (OpenRC) |
| --- | --- | --- |
| See if it runs | `systemctl status kalkidb` | `rc-service kalkidb status` |
| Read the log | `journalctl -u kalkidb` | `less /var/log/kalkidb.log` |
| Use new settings | `sudo systemctl restart kalkidb` | `rc-service kalkidb restart` |

**Moving the program by hand** instead can fail on Fedora and Red Hat: SELinux does not let a service run a file that was moved out of a home
directory. The installer copies it, which avoids that.

### Or as a package

The `.deb` and `.rpm` have the same program, for the same systems, except Alpine. The program is then `/usr/bin/kalkidb` and the documentation is in
`/usr/share/doc/kalkidb`; the rest is where the table says. A package does not start the service, because MongoDB may have the port:

```bash
sudo apt install ./kalkidb-<version>-linux-x86_64.deb     # Debian, Ubuntu
sudo dnf install ./kalkidb-<version>-linux-x86_64.rpm     # Red Hat, Fedora, Amazon Linux
sudo zypper install --allow-unsigned-rpm ./kalkidb-<version>-linux-x86_64.rpm     # openSUSE
sudo systemctl enable --now kalkidb
```

To update, install the newer file; a service that runs is started again with it. `sudo apt remove kalkidb` or `sudo dnf remove kalkidb` leaves the data
in `/var/lib/kalkidb`. Use either a package or `install.sh`, not both: the package refuses to install beside the other. To change from one to the other, remove the first and install the second: your settings in
`/etc/kalkidb/kalkidb.conf` are kept, and it says so when there is something to do. If a new version does not start with your settings, the update ends with a warning that says why.

A service that you have masked (`systemctl mask kalkidb`) stays so, and `install.sh` stops before it changes anything.

## Let other machines in

At first only programs on the same machine can connect, without a password. To open it, put this into `/etc/kalkidb/kalkidb.conf` and restart the service:

```bash
KALKIDB_OPTIONS="--auth --bind_ip 0.0.0.0"
KALKIDB_ROOT_USERNAME=admin
KALKIDB_ROOT_PASSWORD='choose one'
```

Then connect with `kalkidb shell mongodb://admin@<address>:27017`, open port 27017 in the machine's firewall, and encrypt connections that leave your
network: `kalkidb --help` lists the options for TLS.

## Back it up all the time

The service can send its changes to another disk or machine every 10 seconds, so that a lost machine costs you seconds of data. With another disk or
machine mounted at `/mnt/backup`:

```bash
sudo install -d -o kalkidb -g kalkidb -m 700 /mnt/backup/shop
head -c 48 /dev/urandom | base64 -w0 | sudo install -o kalkidb -g kalkidb -m 600 /dev/stdin /etc/kalkidb/backup.key     # keep a copy of this file elsewhere!
```

Put this into `/etc/kalkidb/kalkidb.conf`, restart the service, and run `kalkidb shell --eval 'rs.initiate()'` once:

```bash
KALKIDB_OPTIONS="--replSet rs0 --backupTo /mnt/backup/shop --backupKey /etc/kalkidb/backup.key"
```

If you have let other machines in as above, keep those options and add a key file, which a set with a sign-in needs, also if it is a set of one:

```bash
head -c 48 /dev/urandom | base64 -w0 | sudo install -o kalkidb -g kalkidb -m 600 /dev/stdin /etc/kalkidb/set.key
```

```bash
KALKIDB_OPTIONS="--auth --bind_ip 0.0.0.0 --keyFile /etc/kalkidb/set.key --replSet rs0 --backupTo /mnt/backup/shop --backupKey /etc/kalkidb/backup.key"
```

Then `rs.initiate()` takes a sign-in: `kalkidb shell mongodb://admin@localhost:27017 --eval 'rs.initiate()'`.

For S3, the `AWS_…` variables go into the same file, one on a line. To restore, stop the service, empty its data directory (or move what is in it
elsewhere), and restore as the service's user:

```bash
sudo -u kalkidb kalkidb restore --from /mnt/backup/shop --backupKey /etc/kalkidb/backup.key --dbpath /var/lib/kalkidb
```

Then start the service and run `rs.initiate()` as before: the restored data begins a new set. [More about backups](docs/backups.md)

## Update

Make a [backup](docs/backups.md), unpack the new download and run its `install.sh`. Data and settings stay. The new version builds all indexes again at
its first start, so that one takes longer.

## Remove

```bash
sudo sh /usr/local/share/kalkidb/uninstall.sh                  # keeps the data and the settings
sudo sh /usr/local/share/kalkidb/uninstall.sh --delete-data    # deletes them, too
```

## Which download

`install.sh` tells you if you have the wrong one.

| Your Linux | Download |
| --- | --- |
| Red Hat, Rocky or AlmaLinux 8 and later, Debian 10, Ubuntu 18.04, Fedora, openSUSE Leap 16, Amazon Linux 2023, Arch, and newer ones | `linux-x86_64` |
| The same on a 64-bit ARM processor: Raspberry Pi 3 to 5 with a 64-bit system, AWS Graviton | `linux-aarch64` |
| Alpine | `linux-x86_64-alpine` |

- **It does not run on** Amazon Linux 2, Red Hat 7 and other systems with a glibc older than 2.27, or on 32-bit systems.
- **ARM:** tested on emulated processors only, not on real ones. The speeds we publish were measured on x86-64, and reports over whole collections
  are slower on ARM than those, because their fastest code is for x86-64 only.
- **Raspberry Pi 3 and 4:** the kernel of 64-bit Raspberry Pi OS gives a program less address space, so data files can grow to 256 GB there instead of 512 GB.
- **Bare container images** may lack `tar` and `gzip` for unpacking: `dnf install -y tar gzip` on Amazon Linux.

## On Windows, with WSL 2

KalkiDB runs in the Linux that WSL gives you. We tested it with WSL's kernel and its Ubuntu, but not on Windows itself. What this section says about Windows
is from Microsoft's documentation.

1. In PowerShell: `wsl --install`, then open Ubuntu.
2. Unpack the `linux-x86_64` download in your Linux home directory, not under `/mnt/c`, which is much slower, and run `sudo ./install.sh`.
3. Windows programs reach it at `mongodb://localhost:27017`.

WSL [stops when nothing uses it](https://learn.microsoft.com/windows/wsl/systemd), and services don't count: keep a WSL window open while you need the database.
If the installer finds no systemd, [turn it on](https://learn.microsoft.com/windows/wsl/systemd) or start KalkiDB by hand as above.

## More

In [docs](docs/): [the shell](docs/shell.md), [the dashboard](docs/dashboard.md), [backups](docs/backups.md), [damaged data](docs/repair.md), [compression](docs/compression.md),
[what differs from MongoDB](docs/compatibility.md), [limits](docs/limits.md). KalkiDB is under the [Apache 2.0 license](LICENSE); `licenses` has those of what is in it.
