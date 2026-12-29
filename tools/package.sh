#!/bin/sh
# Makes the downloads for Linux: one tar file each, with the program, the installer, the documentation and the licenses.
# usage: tools/package.sh <kind>...     kinds: x86_64, aarch64 (64-bit ARM), alpine (x86-64), or all
#
# Needs Docker with buildx, on an x86-64 machine, and nothing else. Each kind takes 10 to 20 minutes on 4 cores. The files go to target/packages, with a
# file SHA256SUMS. Only what is committed is built, and --version names that commit. Try each one with installer/check.py.
set -eu
cd "$(dirname "$0")/.."
[ $# -gt 0 ] || { sed -n '3s/^# //p' "$0" >&2; exit 1; }
[ "$1" != all ] || set -- x86_64 aarch64 alpine
# (KALKIDB_COMMIT names it where the source comes without git)
commit=${KALKIDB_COMMIT:-$(git rev-parse --short=10 HEAD)}
when=$(git log -1 --format=%ct 2>/dev/null || date +%s)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
out=$PWD/target/packages
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$out" "$work/source"
git archive HEAD | tar -x -C "$work/source"

# the documentation comes along: --help names it, and links that lead out of it lead to the repository
docs() { # <directory>
    mkdir -p "$1/docs" "$1/licenses"
    cp "$work"/source/docs/*.md "$1/docs/"
    mkdir "$1/docs/scenarios"
    cp "$work"/source/docs/scenarios/*.md "$1/docs/scenarios/"
    web=https://github.com/vinitkumargoel/kalkidb/blob/main
    sed -i -E "s#\]\(\.\./#]($web/#g; s#\]\((scenarios/data|benchmarks\.json|images/)#]($web/docs/\1#g" "$1"/docs/*.md
    sed -i -E "s#\]\(\.\./\.\./#]($web/#g; s#\]\(data#]($web/docs/scenarios/data#g" "$1"/docs/scenarios/*.md
    cp "$work/source/LICENSE" "$1/"
    cp "$work"/source/src/types/*LICENSE.txt "$1/licenses/"
    cp "$work/source/src/doors/web/inter-LICENSE.txt" "$1/licenses/"
    cp "$work/source/src/language/stem/LICENSE" "$1/licenses/stem-LICENSE.txt"
}
for kind; do
    case "$kind" in
        x86_64 | aarch64) arch=$kind libc=gnu name=kalkidb-$version-linux-$kind ;;
        alpine) arch=x86_64 libc=musl name=kalkidb-$version-linux-x86_64-alpine ;;
        *) echo "package.sh: there is no kind $kind" >&2; exit 1 ;;
    esac
    set --
    # behind a proxy
    if [ -n "${SSL_CERT_FILE:-}" ]; then set -- --secret "id=ca,src=$SSL_CERT_FILE"; fi
    if [ -n "${HTTPS_PROXY:-}" ]; then set -- "$@" --network host --build-arg HTTPS_PROXY --build-arg NO_PROXY; fi
    docker buildx build "$@" -f "$work/source/installer/Dockerfile" --build-arg "FOR=$arch-unknown-linux-$libc" --build-arg "KALKIDB_COMMIT=$commit" \
        --output "type=local,dest=$work/program-$kind" "$work/source"
    dir=$work/$name
    mkdir "$dir"
    cp "$work/program-$kind/kalkidb" "$dir/"
    (cd "$work/source/installer" && cp README.md install.sh uninstall.sh kalkidb.service kalkidb.openrc kalkidb.conf "$dir/")
    # install.sh says it when the machine is another
    echo "Linux on $arch" >"$dir/FOR"
    docs "$dir"
    cp "$work/program-$kind"/licenses/* "$dir/licenses/"
    chmod -R u=rwX,go=rX "$dir"
    chmod 755 "$dir/kalkidb" "$dir/install.sh" "$dir/uninstall.sh"
    # the same input gives the same file: sorted, and with the time of the commit
    tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$when" -C "$work" -cf - "$name" | gzip -9n >"$out/$name.tar.gz"
    echo "$out/$name.tar.gz"
done
cd "$out"
sha256sum kalkidb-"$version"-*.tar.gz >SHA256SUMS
