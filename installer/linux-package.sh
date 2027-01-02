#!/bin/sh
# Makes a .deb and an .rpm of an unpacked download for Linux. tools/package.sh runs this.
# usage: installer/linux-package.sh <unpacked download> <version> <x86_64|aarch64> <file without its ending> <new directory to work in>
# Needs dpkg-deb and rpmbuild.
set -eu
from=$(cd "$1" && pwd) version=$2 arch=$3 to=$4
mkdir "$5"
work=$(cd "$5" && pwd)
root=$work/root
export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(date +%s)}"
mkdir -p "$root/usr/bin" "$root/usr/lib/systemd/system" "$root/etc/kalkidb" "$root/usr/share/doc/kalkidb"
cp "$from/kalkidb" "$root/usr/bin/"
cp -R "$from/docs" "$from/licenses" "$from/LICENSE" "$from/README.md" "$root/usr/share/doc/kalkidb/"
cp "$from/LICENSE" "$root/usr/share/doc/kalkidb/copyright"
cp "$from/kalkidb.conf" "$root/etc/kalkidb/"
sed -e "s#^\# Made by .*#\# Made by KalkiDB's package. Settings go into /etc/kalkidb/kalkidb.conf;#" -e 's#/usr/local/bin#/usr/bin#' \
    "$from/kalkidb.service" >"$root/usr/lib/systemd/system/kalkidb.service"
chmod -R u=rwX,go=rX "$root"
chmod 755 "$root/usr/bin/kalkidb"
# it may hold a password
chmod 600 "$root/etc/kalkidb/kalkidb.conf"

# What both kinds run. As with MongoDB's packages, nothing starts by itself: MongoDB may have the port
cat >"$work/before" <<'SH'
if grep -qs "Made by KalkiDB's install.sh" /etc/systemd/system/kalkidb.service; then
    echo "KalkiDB is here already, from its tar file. Remove that first, which keeps data and settings: sudo sh /usr/local/share/kalkidb/uninstall.sh" >&2
    exit 1
fi
SH
cat >"$work/after" <<'SH'
if ! id kalkidb >/dev/null 2>&1; then
    nologin=/bin/false
    for f in /sbin/nologin /usr/sbin/nologin; do [ ! -x "$f" ] || nologin=$f; done
    if grep -q '^kalkidb:' /etc/group; then group="-g kalkidb"; else group=-U; fi
    useradd -r -M $group -d /var/lib/kalkidb -s "$nologin" -c KalkiDB kalkidb
fi
[ -d /var/lib/kalkidb ] || { mkdir -p /var/lib/kalkidb; chown kalkidb:kalkidb /var/lib/kalkidb; chmod 700 /var/lib/kalkidb; }
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload
    # an update: one that runs goes on with the new program. If it doesn't, whoever updates has to hear of it
    if systemctl is-active --quiet kalkidb; then
        since=$(date +%s)
        systemctl restart kalkidb || true
        # with much data it takes long to open, and may still find a fault
        n=0
        state=opens
        while [ $n -lt 60 ] && [ $state = opens ]; do
            sleep 1
            n=$((n + 1))
            log=$(journalctl -u kalkidb -o cat --no-pager --since "@$since" 2>/dev/null || true)
            case "$log" in
                *", ready in "*) state=runs ;;
                # (no log is kept)
                "") if ! systemctl is-active --quiet kalkidb; then state=fails; elif [ $n -ge 4 ]; then state=runs; fi ;;
                *) if ! systemctl is-active --quiet kalkidb || echo "$log" | grep -q '^kalkidb: '; then state=fails; fi ;;
            esac
        done
        if [ $state = fails ]; then
            # what it says itself, which the list of its options may follow
            { echo "$log" | grep '^kalkidb: ' || echo "$log" | tail -n 5; } | tail -n 5 >&2
            echo "WARNING: KalkiDB was updated and does not start now: see above, or journalctl -u kalkidb. Its settings are in /etc/kalkidb/kalkidb.conf" >&2
        fi
    fi
fi
SH
cat >"$work/hint" <<'SH'
    echo "KalkiDB is installed. To start it, now and with the machine: sudo systemctl enable --now kalkidb"
SH
cat >"$work/leave" <<'SH'
    if [ -d /run/systemd/system ]; then systemctl disable --now kalkidb >/dev/null 2>&1 || true; fi
SH
cat >"$work/gone" <<'SH'
if [ -d /run/systemd/system ]; then systemctl daemon-reload || true; fi
SH

# ---- Debian, Ubuntu
case "$arch" in x86_64) debian=amd64 ;; aarch64) debian=arm64 ;; *) echo "linux-package.sh: no such processor: $arch" >&2; exit 1 ;; esac
deb=$work/deb
cp -a "$root" "$deb"
mkdir "$deb/DEBIAN"
cat >"$deb/DEBIAN/control" <<CONTROL
Package: kalkidb
Version: $version
Architecture: $debian
Maintainer: KalkiDB <https://github.com/vinitkumargoel/kalkidb/issues>
Homepage: https://github.com/vinitkumargoel/kalkidb
Section: database
Priority: optional
Installed-Size: $(du -sk "$root" | cut -f1)
Depends: libc6 (>= 2.27), libgcc-s1 | libgcc1, passwd
Description: Small, fast database that speaks MongoDB's protocol
 Drivers and tools made for MongoDB work with it. It is one program, with a
 shell and a dashboard for the browser.
CONTROL
echo /etc/kalkidb/kalkidb.conf >"$deb/DEBIAN/conffiles"
script() { { printf '#!/bin/sh\nset -e\n'; cat; } >"$deb/DEBIAN/$1"; chmod 755 "$deb/DEBIAN/$1"; }
# Settings that install.sh left, and that were changed, are kept. dpkg does not know them, and would ask, where perhaps nobody can answer
cat >"$work/aside" <<'SH'
conf=/etc/kalkidb/kalkidb.conf
if [ "$1" = install ] && [ -z "${2:-}" ] && [ -e "$conf" ]; then mv -f "$conf" "$conf.kept"; fi
SH
cat >"$work/back" <<'SH'
conf=/etc/kalkidb/kalkidb.conf
if [ -e "$conf.kept" ]; then mv -f "$conf.kept" "$conf"; fi
SH
cat "$work/before" "$work/aside" | script preinst
{ echo 'if [ "$1" = configure ]; then'; cat "$work/back"; cat "$work/after"; echo 'if [ -z "${2:-}" ]; then'; cat "$work/hint"; echo fi; echo fi; } | script postinst
{ echo 'if [ "$1" = remove ]; then'; cat "$work/leave"; echo fi; } | script prerm
# (removed before it was ever set up, it still has them aside)
{ echo 'if [ "$1" = abort-install ] || [ "$1" = remove ]; then'; cat "$work/back"; echo fi; echo 'if [ "$1" = purge ]; then rm -f /etc/kalkidb/kalkidb.conf.kept; fi'; cat "$work/gone"; } | script postrm
find "$root" "$deb" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} +
# (xz, because Ubuntu 18.04 and Debian 10 and 11 don't know zstd)
dpkg-deb --root-owner-group -Zxz --build "$deb" "$to.deb" >/dev/null

# ---- Red Hat and its kind, Fedora, openSUSE, Amazon Linux
default=$(sha256sum <"$root/etc/kalkidb/kalkidb.conf" | cut -d' ' -f1)
cat >"$work/spec" <<SPEC
%global debug_package %{nil}
%global __os_install_post %{nil}
%global _build_id_links none
%global _binary_payload w9.gzdio
%global _buildhost localhost
%global use_source_date_epoch_as_buildtime 1
%global clamp_mtime_to_source_date_epoch 1
Name: kalkidb
Version: $version
Release: 1
Summary: Small, fast database that speaks MongoDB's protocol
License: Apache-2.0
URL: https://github.com/vinitkumargoel/kalkidb
AutoReqProv: no
Requires: glibc >= 2.27
Requires: libgcc_s.so.1()(64bit)
Requires(post): /usr/sbin/useradd
%description
Drivers and tools made for MongoDB work with it. It is one program, with a
shell and a dashboard for the browser.
%install
mkdir -p %{buildroot}
cp -a $root/. %{buildroot}/
%pre
$(cat "$work/before")
%post
$(cat "$work/after")
if [ "\$1" = 1 ]; then
$(cat "$work/hint")
    # (rpm gives changed settings this name when the package is removed. Other settings may have taken their place since)
    if [ -e /etc/kalkidb/kalkidb.conf.rpmsave ] && [ "\$(sha256sum </etc/kalkidb/kalkidb.conf | cut -d' ' -f1)" = $default ]; then
        echo "The settings of the KalkiDB that was here before are in /etc/kalkidb/kalkidb.conf.rpmsave, and are not used now: this one starts without a sign-in and with its data in /var/lib/kalkidb. To go on with them: sudo mv /etc/kalkidb/kalkidb.conf.rpmsave /etc/kalkidb/kalkidb.conf"
    fi
fi
%preun
if [ "\$1" = 0 ]; then
$(cat "$work/leave")
fi
%postun
$(cat "$work/gone")
%files
%defattr(-,root,root,-)
/usr/bin/kalkidb
/usr/lib/systemd/system/kalkidb.service
%dir /etc/kalkidb
%attr(600,root,root) %config(noreplace) /etc/kalkidb/kalkidb.conf
/usr/share/doc/kalkidb
SPEC
rpmbuild -bb --quiet --target "$arch-linux" --define "_topdir $work/rpm" --define "_rpmdir $work/out" "$work/spec"
cp "$work/out/$arch/kalkidb-$version-1.$arch.rpm" "$to.rpm"
