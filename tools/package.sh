#!/bin/sh
# Makes the downloads of a release: for each system the program with its documentation and licenses, and for Linux an installer and packages.
# usage: tools/package.sh <kind>...     kinds: x86_64, aarch64 (64-bit ARM), alpine (x86-64), windows, macos-aarch64 (Apple silicon), macos-x86_64, or all
#
# Needs Docker with buildx, on an x86-64 machine with Debian or Ubuntu, and `apt install zip rpm`. Each kind takes 5 to 20 minutes on 4 cores.
# The files go to target/packages, with a file SHA256SUMS. Only what is committed is built, and --version names that commit. Try each one with installer/check.py.
set -eu
cd "$(dirname "$0")/.."
[ $# -gt 0 ] || { sed -n '3s/^# //p' "$0" >&2; exit 1; }
[ "$1" != all ] || set -- x86_64 aarch64 alpine windows macos-aarch64 macos-x86_64
# (KALKIDB_COMMIT names it where the source comes without git)
commit=${KALKIDB_COMMIT:-$(git rev-parse --short=10 HEAD)}
when=$(git log -1 --format=%ct 2>/dev/null || date +%s)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
out=$PWD/target/packages
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# from nothing, so that SHA256SUMS never lists a file of another commit; more kinds of the same commit may be added
if [ "$(cat "$out/COMMIT" 2>/dev/null)" != "$commit" ] && [ -n "$(ls -A "$out" 2>/dev/null)" ]; then
    echo "package.sh: $out has files of another commit: move or delete them first" >&2
    exit 1
fi
mkdir -p "$out" "$work/source"
echo "$commit" >"$out/COMMIT"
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
    cp "$work/source/src/doors/web/geist-LICENSE.txt" "$1/licenses/"
    cp "$work/source/src/language/stem/LICENSE" "$1/licenses/stem-LICENSE.txt"
}
for kind; do
    file=Dockerfile exe=kalkidb readme=README.md
    case "$kind" in
        x86_64 | aarch64) target=$kind-unknown-linux-gnu name=kalkidb-$version-linux-$kind ;;
        alpine) target=x86_64-unknown-linux-musl name=kalkidb-$version-linux-x86_64-alpine ;;
        windows) target=x86_64-pc-windows-gnu name=kalkidb-$version-windows-x86_64 file=other.Dockerfile exe=kalkidb.exe readme=README-windows.md ;;
        macos-aarch64 | macos-x86_64) target=${kind#macos-}-apple-darwin name=kalkidb-$version-$kind file=other.Dockerfile readme=README-macos.md ;;
        *) echo "package.sh: there is no kind $kind" >&2; exit 1 ;;
    esac
    set --
    # behind a proxy
    if [ -n "${SSL_CERT_FILE:-}" ]; then set -- --secret "id=ca,src=$SSL_CERT_FILE"; fi
    if [ -n "${HTTPS_PROXY:-}" ]; then set -- "$@" --network host --build-arg HTTPS_PROXY --build-arg NO_PROXY; fi
    docker buildx build "$@" -f "$work/source/installer/$file" --build-arg "FOR=$target" --build-arg "KALKIDB_COMMIT=$commit" \
        --output "type=local,dest=$work/program-$kind" "$work/source"
    dir=$work/$name
    mkdir "$dir"
    cp "$work/program-$kind/$exe" "$dir/"
    cp "$work/source/installer/$readme" "$dir/README.md"
    docs "$dir"
    cp "$work/program-$kind"/licenses/* "$dir/licenses/"
    case "$kind" in x86_64 | aarch64 | alpine)
        (cd "$work/source/installer" && cp install.sh uninstall.sh kalkidb.service kalkidb.openrc kalkidb.conf "$dir/")
        # install.sh says it when the machine is another
        echo "Linux on ${target%%-*}" >"$dir/FOR"
        ;;
    esac
    chmod -R u=rwX,go=rX "$dir"
    chmod 755 "$dir/$exe"
    # the same input gives the same file: sorted, and with the time of the commit
    if [ "$kind" = windows ]; then
        cp "$dir/$exe" "$out/$name.exe"
        find "$dir" -exec touch -d "@$when" {} +
        (cd "$work" && find "$name" -type f | LC_ALL=C sort | TZ=UTC zip -q -X -9 "$name.zip" -@)
        mv "$work/$name.zip" "$out/"
        echo "$out/$name.zip and .exe"
        continue
    fi
    [ ! -e "$dir/install.sh" ] || chmod 755 "$dir/install.sh" "$dir/uninstall.sh"
    tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$when" -C "$work" -cf - "$name" | gzip -9n >"$out/$name.tar.gz"
    echo "$out/$name.tar.gz"
    case "$kind" in x86_64 | aarch64)
        SOURCE_DATE_EPOCH=$when "$work/source/installer/linux-package.sh" "$dir" "$version" "$kind" "$out/$name" "$work/package-$kind"
        echo "$out/$name.deb and .rpm"
        ;;
    esac
done
cd "$out"
sha256sum kalkidb-"$version"-* >SHA256SUMS
