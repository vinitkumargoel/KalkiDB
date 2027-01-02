#!/bin/sh
# Installs KalkiDB from this directory as a service, or updates it. Data and settings that are there already stay as they are.
# usage: sudo ./install.sh [--no-start]
set -eu
# (nobody else may write to what this makes, whatever whoever runs it has set)
umask 022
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

# masked, it is a link to /dev/null, and is not to start. The mask of a package that is gone stays
for f in /etc/systemd/system/kalkidb.service /run/systemd/system/kalkidb.service; do
    [ "$(readlink -f "$f" 2>/dev/null)" != /dev/null ] || fail "the service kalkidb is masked, so that it can't start. Nothing was changed. To allow it again: sudo systemctl unmask kalkidb"
done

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
# It takes the old one's place in one step, so that a server that runs goes on with the old one until it is started again. It is on the
# disk before that, or a power cut could leave an empty file.
place() { # <file> <where to> <mode>
    cp "$1" "$2.new"
    chown 0:0 "$2.new"
    chmod "$3" "$2.new"
    sync "$2.new" 2>/dev/null || sync
    mv -f "$2.new" "$2"
}
mkdir -p /usr/local/bin "$share"
old=
[ ! -x "$bin" ] || old=$("$bin" --version 2>/dev/null || true)
place "$here/kalkidb" "$bin" 755
rm -rf "$share/docs" "$share/licenses"
cp -R "$here/docs" "$here/licenses" "$here/LICENSE" "$here/README.md" "$here/uninstall.sh" "$share/"
chown -R 0:0 "$share"
chmod -R u=rwX,go=rX "$share"

if purges; then
    keep=
    if [ -d "${conf%/*}" ]; then
        keep=$(mktemp -d)
        cp -a "${conf%/*}/." "$keep/"
    fi
    dpkg --purge kalkidb >/dev/null || fail "the package kalkidb was removed, but not its settings: finish that with sudo apt purge kalkidb, and keep a copy of ${conf%/*}"
    if [ -n "$keep" ]; then
        mkdir -p "${conf%/*}"
        cp -a "$keep/." "${conf%/*}/"
        sync
        rm -rf "$keep"
    fi
fi
[ -d "$data" ] || { mkdir -p "$data"; chown kalkidb:kalkidb "$data"; chmod 700 "$data"; }
if [ ! -e "$conf" ]; then
    mkdir -p "${conf%/*}"
    # dnf gives the settings of a package that it removes another name, and the .deb puts those that it finds aside until it is set up.
    # They say where the data is
    # (it may hold a password)
    for was in "$conf.rpmsave" "$conf.kept"; do
        if [ ! -e "$conf" ] && [ -e "$was" ]; then
            place "$was" "$conf" 600
            # one that stays would pass for newer settings when the package comes back
            rm -f "$was"
            echo "Took over the settings of the package, which were in $was"
        fi
    done
    [ -e "$conf" ] || place "$here/kalkidb.conf" "$conf" 600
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
    place "$here/kalkidb.service" "$unit" 644
    ! has restorecon || restorecon -RF "$bin" "$share" "$unit" "${conf%/*}" "$data" 2>/dev/null || true
    systemctl enable kalkidb >/dev/null 2>&1 || true
    sync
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
    place "$here/kalkidb.openrc" /etc/init.d/kalkidb 755
    rc-update add kalkidb default >/dev/null
    sync
    if [ $start = yes ]; then
        lines=$(cat /var/log/kalkidb.log 2>/dev/null | wc -l)
        rc-service kalkidb restart
        wait_for "tail -n +$((lines + 1)) /var/log/kalkidb.log" "rc-service kalkidb status"
    fi
    echo "Log: /var/log/kalkidb.log      Settings: $conf"
else
    sync
    echo "This system has neither systemd nor OpenRC, so nothing starts it by itself. By hand:"
    echo "    kalkidb --dbpath <directory of yours>"
fi
echo "To remove it: sudo sh $share/uninstall.sh"
