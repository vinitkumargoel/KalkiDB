#!/bin/sh
# Installs KalkiDB from this directory as a service, or updates it. Data and settings that are there already stay as they are.
# usage: sudo ./install.sh [--no-start]
set -eu
start=yes
case "${1:-}" in
    "") ;;
    --no-start) start=no ;;
    *) echo "usage: sudo ./install.sh [--no-start]" >&2; exit 1 ;;
esac
fail() {
    echo "install.sh: $*" >&2
    exit 1
}
has() { command -v "$1" >/dev/null 2>&1; }

here=$(cd "$(dirname "$0")" && pwd)
bin=/usr/local/bin/kalkidb
share=/usr/local/share/kalkidb
conf=/etc/kalkidb/kalkidb.conf
data=/var/lib/kalkidb
[ "$(id -u)" = 0 ] || fail "needs root: sudo $0"
[ "$(uname -s)" = Linux ] || fail "this download is for Linux"
[ -f "$here/kalkidb" ] || fail "there is no program beside this script: unpack the whole download"

# One service can't come from both: updates of the package would change files that nobody uses any more
if [ -e /usr/lib/systemd/system/kalkidb.service ] || [ -e /lib/systemd/system/kalkidb.service ]; then
    fail "KalkiDB is here already, from its package. Update that, or remove it first, which keeps data and settings: sudo apt remove kalkidb, or sudo dnf remove kalkidb (which renames the settings, and this script takes them over)"
fi

# a package that was removed still owns the settings, and would delete them with the last of it (apt purge)
purges() { has dpkg-query && [ "$(dpkg-query -W -f '${db:Status-Status}' kalkidb 2>/dev/null)" = config-files ]; }

# before anything is changed: does it run here?
if ! version=$("$here/kalkidb" --version 2>&1); then
    echo "$version" >&2
    file=$(cat "$here/FOR" 2>/dev/null || echo unknown)
    case "$file" in
        *"$(uname -m)"*) ;;
        *) fail "this download is for $file, and this machine is $(uname -m)" ;;
    esac
    case "$version" in
        *GLIBC_*) fail "this Linux is too old: KalkiDB needs glibc 2.27 or newer, as in Red Hat 8, Debian 10, Ubuntu 18.04 or Amazon Linux 2023" ;;
        *libgcc_s*) fail "the library libgcc_s.so.1 is missing: install the package libgcc-s1 (Debian, Ubuntu) or libgcc (Red Hat, Fedora)" ;;
    esac
    set -- /lib/ld-musl-*
    [ ! -e "$1" ] || fail "this Linux needs the download whose name ends in -alpine"
    fail "the program does not run here"
fi

# the user it runs as
id kalkidb >/dev/null 2>&1 || has useradd || { has adduser && has addgroup; } || fail "there is no useradd to make the user kalkidb with: install the package shadow-utils (Red Hat, Fedora, Amazon Linux) or passwd (Debian, Ubuntu)"
nologin=/bin/false
for f in /sbin/nologin /usr/sbin/nologin; do
    [ ! -x "$f" ] || nologin=$f
done
if ! id kalkidb >/dev/null 2>&1; then
    if has useradd; then
        # (a group of this name may be there from before)
        if grep -q '^kalkidb:' /etc/group; then group="-g kalkidb"; else group=-U; fi
        useradd -r -M $group -d "$data" -s "$nologin" -c KalkiDB kalkidb
    else
        grep -q '^kalkidb:' /etc/group || addgroup -S kalkidb
        adduser -S -D -H -h "$data" -s "$nologin" -G kalkidb -g KalkiDB kalkidb
    fi
fi

# A new file in its place, never one that was moved here: SELinux would keep the label of the home directory and refuse to start it.
# It takes the old one's place in one step, so that a server that runs goes on with the old one until it is started again.
mkdir -p /usr/local/bin "$share"
old=
[ ! -x "$bin" ] || old=$("$bin" --version 2>/dev/null || true)
cp "$here/kalkidb" "$bin.new"
chown 0:0 "$bin.new"
chmod 755 "$bin.new"
mv -f "$bin.new" "$bin"
rm -rf "$share/docs" "$share/licenses"
cp -R "$here/docs" "$here/licenses" "$here/LICENSE" "$here/README.md" "$here/uninstall.sh" "$share/"
chown -R 0:0 "$share"
chmod -R u=rwX,go=rX "$share"

if purges; then
    keep=$(mktemp -d)
    cp -a "${conf%/*}/." "$keep/"
    dpkg --purge kalkidb >/dev/null || fail "the package kalkidb was removed, but not its settings: finish that with sudo apt purge kalkidb, and keep a copy of ${conf%/*}"
    mkdir -p "${conf%/*}"
    cp -a "$keep/." "${conf%/*}/"
    rm -rf "$keep"
fi
[ -d "$data" ] || { mkdir -p "$data"; chown kalkidb:kalkidb "$data"; chmod 700 "$data"; }
if [ ! -e "$conf" ]; then
    mkdir -p "${conf%/*}"
    # dnf gives the settings of a package that it removes another name. They say where the data is
    if [ -e "$conf.rpmsave" ]; then
        cp "$conf.rpmsave" "$conf"
        echo "Took over the settings of the package from $conf.rpmsave"
    else
        cp "$here/kalkidb.conf" "$conf"
    fi
    # it may hold a password
    chown 0:0 "$conf"
    chmod 600 "$conf"
fi

if [ -n "$old" ]; then echo "Updated: $old -> $version"; else echo "Installed: $version"; fi

# what a server says when it is up, or why it isn't
wait_for() { # <command that shows the log> <command that succeeds while the service is well>
    n=0
    while [ $n -lt 60 ]; do
        sleep 1
        n=$((n + 1))
        log=$(sh -c "$1" 2>/dev/null || true)
        case "$log" in
            # (with the comma: "already in use" is not it)
            *", ready in "*) echo "It runs, and starts with the machine. Connect to mongodb://localhost:27017 (or the port in $conf)"; return ;;
        esac
        if ! sh -c "$2" >/dev/null 2>&1 || echo "$log" | grep -q '^kalkidb: '; then
            echo "$log" >&2
            case "$log" in
                *"in use"*) echo "Another program, perhaps MongoDB, has the port. Set KALKIDB_OPTIONS=\"--port 27018\" in $conf, and run this again." >&2 ;;
            esac
            fail "the service does not start: see above"
        fi
    done
    echo "It is still starting, which takes long with much data."
}
unit=/etc/systemd/system/kalkidb.service
if has systemctl; then
    cp "$here/kalkidb.service" "$unit"
    chown 0:0 "$unit"
    chmod 644 "$unit"
    ! has restorecon || restorecon -RF "$bin" "$share" "$unit" "${conf%/*}" "$data" 2>/dev/null || true
    systemctl enable kalkidb >/dev/null 2>&1 || true
    if [ -d /run/systemd/system ]; then
        systemctl daemon-reload
        if [ $start = yes ]; then
            systemctl reset-failed kalkidb >/dev/null 2>&1 || true
            since=$(date +%s)
            systemctl restart kalkidb
            wait_for "journalctl -u kalkidb -o cat --no-pager --since @$since" "systemctl is-active kalkidb"
        fi
        echo "Log: journalctl -u kalkidb      Settings: $conf"
    else
        echo "systemd does not run now. The service starts with the machine."
    fi
elif has openrc-run || [ -x /sbin/openrc-run ]; then
    cp "$here/kalkidb.openrc" /etc/init.d/kalkidb
    chown 0:0 /etc/init.d/kalkidb
    chmod 755 /etc/init.d/kalkidb
    rc-update add kalkidb default >/dev/null
    if [ $start = yes ]; then
        lines=$(cat /var/log/kalkidb.log 2>/dev/null | wc -l)
        rc-service kalkidb restart
        wait_for "tail -n +$((lines + 1)) /var/log/kalkidb.log" "rc-service kalkidb status"
    fi
    echo "Log: /var/log/kalkidb.log      Settings: $conf"
else
    echo "This system has neither systemd nor OpenRC, so nothing starts it by itself. By hand:"
    echo "    kalkidb --dbpath <directory of yours>"
fi
echo "To remove it: sudo sh $share/uninstall.sh"
