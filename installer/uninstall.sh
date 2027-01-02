#!/bin/sh
# Removes KalkiDB as install.sh installed it. The data, the settings and the user kalkidb stay, unless they are to go too.
# usage: sudo sh uninstall.sh [--delete-data]
set -eu
all=no
case "${1:-}" in
    "") ;;
    --delete-data) all=yes ;;
    *) echo "usage: sudo sh uninstall.sh [--delete-data]" >&2; exit 1 ;;
esac
[ "$(id -u)" = 0 ] || { echo "uninstall.sh: needs root: sudo sh $0 $*" >&2; exit 1; }
has() { command -v "$1" >/dev/null 2>&1; }
data=/var/lib/kalkidb
conf=/etc/kalkidb/kalkidb.conf
at=$(sed -n "s/^KALKIDB_DATA=//p" "$conf" 2>/dev/null | tail -n 1 | tr -d "\"'")

if has systemctl; then
    # an error here must not leave a server running without its program
    if [ -d /run/systemd/system ] && systemctl is-active --quiet kalkidb; then systemctl stop kalkidb; fi
    systemctl disable kalkidb >/dev/null 2>&1 || true
    rm -f /etc/systemd/system/kalkidb.service
    [ ! -d /run/systemd/system ] || systemctl daemon-reload
elif [ -e /etc/init.d/kalkidb ]; then
    ! rc-service kalkidb status >/dev/null 2>&1 || rc-service kalkidb stop
    rc-update del kalkidb default >/dev/null 2>&1 || true
    rm -f /etc/init.d/kalkidb
fi
# one that its service has lost track of. Those that other users have started are theirs
ours() {
    for p in /proc/[0-9]*; do
        case "$(readlink "$p/exe" 2>/dev/null)" in
            /usr/local/bin/kalkidb*) [ "$(stat -c %U "$p" 2>/dev/null)" != kalkidb ] || echo "${p#/proc/}" ;;
        esac
    done
}
n=0
while left=$(ours) && [ -n "$left" ]; do
    [ $n != 0 ] || kill $left 2>/dev/null || true
    n=$((n + 1))
    [ $n -le 120 ] || { echo "uninstall.sh: the server does not stop (process $left). Nothing was deleted" >&2; exit 1; }
    sleep 1
done
rm -f /usr/local/bin/kalkidb /usr/local/bin/kalkidb.new
rm -rf /usr/local/share/kalkidb
echo "KalkiDB is removed."
if [ $all = yes ]; then
    # a link leads to a place that may hold other things, too
    linked=$([ ! -L "$data" ] || readlink -f "$data" || true)
    rm -rf "$data" 2>/dev/null || true
    rm -rf /etc/kalkidb /etc/systemd/system/kalkidb.service.d
    rm -f /var/log/kalkidb.log
    if id kalkidb >/dev/null 2>&1; then
        if has userdel; then userdel kalkidb; elif has deluser; then deluser kalkidb; else echo "Remove the user kalkidb yourself: there is no userdel here."; fi
    fi
    if [ -n "$linked" ]; then
        echo "Its settings are deleted, too. $data was a link, and is gone. The data is in $linked and was not touched: delete it yourself if you don't need it."
    elif [ -n "$(find "$data" -mindepth 1 ! -type d 2>/dev/null | head -n 1)" ]; then
        echo "uninstall.sh: its settings are deleted, but not all of its data in $data: delete the rest yourself" >&2
        exit 1
    else
        echo "Its data in $data and its settings are deleted, too."
        [ ! -d "$data" ] || echo "The directory itself is still there, because a disk is mounted in it."
    fi
    if [ -n "$at" ] && [ "$at" != "$data" ]; then echo "The data in $at was not touched: delete it yourself if you don't need it."; fi
else
    echo "The data in ${at:-$data} and the settings in $conf are still there. install.sh finds them again; sudo sh uninstall.sh --delete-data deletes them."
fi
