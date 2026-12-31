---
title: Install
description: "Install KalkiDB with Docker, a Linux package or installer, or build it from source with Rust. Also Windows, macOS, checking and removing it."
seo: "Install with Docker, Linux or from source | KalkiDB"
---

KalkiDB is a single program, a server, with nothing to install beside it. Choose one way:

| You have | Take |
| --- | --- |
| Docker | [the image](#run-it-with-docker) |
| Debian, Ubuntu, Red Hat, Fedora, openSUSE | [the package](#linux-package) or [the installer](#linux-installer) |
| Alpine | [the installer](#linux-installer), from the Alpine download |
| Windows | Docker, or [Linux inside WSL 2](#run-it-on-windows) |
| macOS | Docker (not tried on a Mac), or [the experimental build](#run-it-on-macos) |
| Rust, and a few minutes | [the source](#build-from-source-with-rust) |

## Run it with Docker

To try it, with the database and the dashboard reachable from this machine only:

```bash
docker run -d --name kalkidb -v kalkidb-data:/data \
  -p 127.0.0.1:27017:27017 -p 127.0.0.1:28017:28017 \
  -e KALKIDB_ROOT_USERNAME=admin -e KALKIDB_ROOT_PASSWORD=change-me \
  ghcr.io/vinitkumargoel/kalkidb:latest --dashboard 0.0.0.0:28017
```

The image is for x86-64 processors. On 64-bit ARM, take the [installer](#linux-installer) or the [package](#linux-package).

The image always asks for a sign-in, so the command makes a first user, `admin`, with the password `change-me`: choose your own. The [dashboard](dashboard.md) is at <http://localhost:28017>. Open a shell in the container, and type the password at the prompt:

```bash
docker exec -it kalkidb kalkidb shell -u admin
```

For a server you keep, use Docker Compose and a password file instead. Remove the container above first, with `docker rm -f kalkidb`, since both want port 27017.

1. Make the password file. The server runs as user 65532, who has to be able to read it:

   ```bash
   openssl rand -hex 24 > kalkidb-password
   sudo chown 65532 kalkidb-password && sudo chmod 400 kalkidb-password
   ```

2. Save this as `compose.yaml` beside it:

   ```yaml
   services:
     kalkidb:
       image: ghcr.io/vinitkumargoel/kalkidb:0.1.71
       restart: unless-stopped
       stop_grace_period: 60s
       ports:
         - "127.0.0.1:27017:27017"
         - "127.0.0.1:28017:28017"
       volumes:
         - data:/data
       environment:
         KALKIDB_ROOT_USERNAME: admin
         KALKIDB_ROOT_PASSWORD_FILE: /run/secrets/password
       command: ["--dashboard", "0.0.0.0:28017"]
       secrets: [password]
   volumes:
     data:
   secrets:
     password:
       file: ./kalkidb-password
   ```

3. Start it, and open a shell in it:

   ```bash
   docker compose up -d --wait
   docker compose exec kalkidb kalkidb shell -u admin
   ```

   It asks for the password, which `cat` can't read as your user any more: `sudo cat kalkidb-password` shows it.

Options of the server go after the image's name, or into `command:`. The image itself sets `--dbpath /data`, `--bind_ip 0.0.0.0` and `--auth`, so leave those out: an option that comes twice is refused.

> [!WARNING]
> Docker opens published ports past the machine's firewall. Keep `127.0.0.1:` in front of them unless other machines need the database, and then [use TLS](security.md#encrypt-connections).

To stop and start it again, use `docker stop kalkidb` and `docker start kalkidb`. The data stays in the volume `kalkidb-data`.

## Linux installer

Download the `linux-….tar.gz` for your processor, or the one for Alpine, with `SHA256SUMS` beside it. In that folder:

```bash
sha256sum --check --ignore-missing SHA256SUMS     # has to say OK
tar xzf kalkidb-*-linux-x86_64.tar.gz
cd kalkidb-*/
sudo ./install.sh
```

That is for x86-64. On ARM, the file ends in `-linux-aarch64.tar.gz`. On Alpine, whose `sha256sum` has fewer options and which has no `sudo` at first, run this as root:

```bash
grep alpine SHA256SUMS | sha256sum -c     # has to say OK
tar xzf kalkidb-*-alpine.tar.gz
cd kalkidb-*/
./install.sh
```

It makes a service that starts with the machine, for systemd or OpenRC.

| | |
| --- | --- |
| Program | `/usr/local/bin/kalkidb` |
| Settings | `/etc/kalkidb/kalkidb.conf` |
| Data | `/var/lib/kalkidb` |
| Service | `kalkidb` |

```bash
systemctl status kalkidb             # does it run?
journalctl -u kalkidb                # what does it say?
sudo systemctl restart kalkidb       # after a change of the settings
```

Server options go into the settings file, on one line:

```bash
KALKIDB_OPTIONS="--auth --compress"
```

It needs glibc 2.27 or later (Debian 10, Ubuntu 18.04, Red Hat 8 and newer), on x86-64 or 64-bit ARM. The ARM build has been tested on emulated processors only. On Alpine, use `rc-service kalkidb status` and `rc-service kalkidb restart`, and read the log in `/var/log/kalkidb.log`.

To remove it, and keep the data and the settings: `sudo sh /usr/local/share/kalkidb/uninstall.sh`. [Update KalkiDB](updating.md) says how to take a newer version.

## Linux package

```bash
sudo apt install ./kalkidb-<version>-linux-x86_64.deb      # Debian, Ubuntu
sudo dnf install ./kalkidb-<version>-linux-x86_64.rpm      # Red Hat, Fedora, Amazon Linux
sudo zypper install --allow-unsigned-rpm ./kalkidb-<version>-linux-x86_64.rpm   # openSUSE
sudo systemctl enable --now kalkidb
```

A package doesn't start the service by itself, because MongoDB may be using the port. The program is then `/usr/bin/kalkidb`; settings and data are where the installer puts them. Use the package or the installer, not both.

## Build from source with Rust

You need Linux, [Rust](https://rustup.rs) and a C compiler.

```bash
git clone https://github.com/vinitkumargoel/kalkidb
cd kalkidb
cargo build --release
./target/release/kalkidb --dbpath ./data
```

The last line starts the server. The program is `target/release/kalkidb`: copy it into a folder of your `PATH` to call it `kalkidb`, as the guide does.

`tools/tuned.sh` makes the build that the downloads have, which writes about a tenth faster. It takes about three times as long, and needs `rustup component add llvm-tools` once.

## Run it on Windows

Use Docker, or the Linux download inside WSL 2. We tried it with WSL's kernel and Ubuntu, but not on Windows itself:

1. In PowerShell, run `wsl --install`, and open Ubuntu.
2. Unpack the `linux-x86_64` download in your Linux home directory, not under `/mnt/c`, and run `sudo ./install.sh`.
3. Windows programs reach it at `mongodb://localhost:27017`. Keep a WSL window open while you need the database.

> [!WARNING]
> There is also a `kalkidb.exe`. It has only been tried under Wine, never on a real Windows. It has no `--compress`, and it doesn't run as a service.

## Run it on macOS

Use Docker, or the experimental build for macOS 14.4 or later. The one for Apple silicon has run this guide's examples on one Mac, the one for Intel has never run on a real Mac. Neither is signed, so macOS has to be told once that you trust it:

```bash
xattr -d com.apple.quarantine kalkidb
./kalkidb --dbpath ~/kalkidb
```

## Check that the server runs

On a server that asks for no sign-in:

```bash
kalkidb status
```

This answers with one line of JSON that begins with `{"ok":1`. With Docker, `docker ps` shows the container as `healthy`. If MongoDB has port 27017 already, start KalkiDB with `--port 27018`. The dashboard is then on 28018, always 1000 above.

If a sign-in is on, add `-u admin`, or give the address with the user in it: see [the shell](shell.md#sign-in-with-a-user-and-password).

**Next:** [store and find your first documents](first-steps.md).
