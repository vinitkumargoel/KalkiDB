#!/bin/sh
# Tries a .deb or .rpm in Docker: install, start, write, update, remove. With systemd in the image, as a service.
# usage: installer/check-package.sh <file.deb|file.rpm> <image>...     exit 0 only if all is well
set -eu
file=$(realpath "$1")
shift
bad=0
for image; do
    how= start="sleep infinity"
    case "$image" in *-init*) how="--privileged --cgroupns=private --tmpfs /run" start= ;; esac
    # (no network is needed: what the packages depend on is in every image)
    box=$(docker run -d --network none $how -v "$file:/${file##*/}:ro" "$image" $start)
    if docker exec -i -e "FILE=/${file##*/}" "$box" sh -eu >"/tmp/check-package.$$" 2>&1 <<'SH'
case "$FILE" in
*.deb) add="dpkg -i" again="dpkg -i" away="dpkg -r kalkidb" ;;
# (Fedora's rpm wants a signature, which dnf doesn't for a file)
*) add="rpm -i --nosignature" again="rpm -U --force --nosignature" away="rpm -e kalkidb" ;;
esac
n=0
while [ -d /run/systemd/system ] && ! systemctl list-units >/dev/null 2>&1 && [ $n -lt 30 ]; do sleep 1; n=$((n + 1)); done
is() { [ "$2" = "$3" ] || { echo "WRONG: $1: '$2' and not '$3'"; exit 1; }; }
say() { kalkidb shell --quiet --eval "$1" 2>&1 | tail -n 1; }
up() {
    if [ -d /run/systemd/system ]; then systemctl start kalkidb
    else
        # (chroot, because not every image has su)
        setsid chroot --userspec=kalkidb:kalkidb / sh -c "exec /usr/bin/kalkidb --dbpath /var/lib/kalkidb" >/tmp/log 2>&1 </dev/null &
    fi
    n=0
    until kalkidb shell --quiet --eval 1 >/dev/null 2>&1; do n=$((n + 1)); [ $n -lt 40 ] || { cat /tmp/log; echo "WRONG: does not start"; exit 1; }; sleep .5; done
}
# settings that are there already, from install.sh, are kept, and nobody is asked about them
mkdir -p /etc/kalkidb
(umask 077; echo "# from before" >/etc/kalkidb/kalkidb.conf)
$add "$FILE" </dev/null
is "settings from before" "$(cat /etc/kalkidb/kalkidb.conf)" "# from before"
kalkidb --version
is "rights of the data" "$(stat -c '%U %a' /var/lib/kalkidb)" "kalkidb 700"
is "rights of the settings" "$(stat -c '%U %a' /etc/kalkidb/kalkidb.conf)" "root 600"
up
if [ -d /run/systemd/system ]; then systemctl enable kalkidb; fi
say 'db.birds.insertOne({ _id: 1, legs: 2 })' >/dev/null
is "a count" "$(say 'db.birds.countDocuments({})')" 1
echo '# mine' >>/etc/kalkidb/kalkidb.conf
$again "$FILE"
is "settings after an update" "$(tail -n 1 /etc/kalkidb/kalkidb.conf)" "# mine"
[ ! -d /run/systemd/system ] || is "the service after an update" "$(systemctl is-active kalkidb)" active
if [ -d /run/systemd/system ]; then
    # an update that doesn't come up again says so
    cp /etc/kalkidb/kalkidb.conf /tmp/conf
    echo 'KALKIDB_OPTIONS="--nonsense"' >>/etc/kalkidb/kalkidb.conf
    said=$($again "$FILE" 2>&1)
    case "$said" in *"unknown option"*"does not start now"*) ;; *) echo "WRONG: nobody hears that the new one does not start, or why: $said"; exit 1 ;; esac
    cp /tmp/conf /etc/kalkidb/kalkidb.conf
    systemctl reset-failed kalkidb || true
fi
up
is "a count after an update" "$(say 'db.birds.countDocuments({})')" 1
$away
[ ! -e /usr/bin/kalkidb ] || { echo "WRONG: the program is still there"; exit 1; }
[ ! -d /run/systemd/system ] || is "the service after removing" "$(systemctl is-active kalkidb || true)" inactive
[ -n "$(ls /var/lib/kalkidb)" ] || { echo "WRONG: the data is gone"; exit 1; }
# beside install.sh's
mkdir -p /etc/systemd/system
echo "# Made by KalkiDB's install.sh" >/etc/systemd/system/kalkidb.service
if $add "$FILE" >/dev/null 2>&1; then echo "WRONG: installs beside the other"; exit 1; fi
SH
    then echo "ok    $image"; else echo "FAIL  $image"; tail -n 25 "/tmp/check-package.$$"; bad=1; fi
    docker rm -f "$box" >/dev/null
done
exit $bad
