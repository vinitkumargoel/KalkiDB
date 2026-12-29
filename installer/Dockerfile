# syntax=docker/dockerfile:1
# Builds the program for the downloads: tools/package.sh runs this and packs what comes out. The digests fix the exact images.
#   --build-arg FOR=x86_64-unknown-linux-gnu    for all common Linux systems
#   --build-arg FOR=aarch64-unknown-linux-gnu   the same on 64-bit ARM, also built on x86-64
#   --build-arg FOR=x86_64-unknown-linux-musl   for Alpine: one file that needs no library at all

FROM rust:1.100-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e AS rust
# runs the ARM program while it is tuned on another processor
FROM ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd AS qemu
RUN apt-get update -qq && apt-get install -qq --no-install-recommends qemu-user >/dev/null

# A program needs the glibc of the system it was built on, or a newer one. This one is old enough for Red Hat 8. It gets no updates
# any more, but nothing of it ends up in the download: libraries that the program uses are those of the user's system.
FROM ubuntu:18.04@sha256:152dc042452c496007f07ca9127571cb9c29697f42acbfad72324b2bb2e43c98 AS build
ARG FOR=x86_64-unknown-linux-gnu
RUN <<'RUN'
set -eu
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -qq --no-install-recommends ca-certificates gcc-8 g++-8 libc6-dev make >/dev/null
for t in gcc g++; do ln -s /usr/bin/$t-8 /usr/local/bin/$t; done
ln -s gcc /usr/local/bin/cc
case "$FOR" in
*-musl)
    apt-get install -qq --no-install-recommends musl-tools >/dev/null
    # (the one that the package has makes code that can't be laid out at random addresses)
    printf '#!/bin/sh\nexec gcc "$@" -specs /usr/lib/%s-linux-musl/musl-gcc.specs\n' "$(uname -m)" >/usr/local/bin/musl-gcc
    chmod +x /usr/local/bin/musl-gcc
    ;;
"$(uname -m)"-*) ;;
*)
    arch=${FOR%%-*}-linux-gnu
    apt-get install -qq --no-install-recommends gcc-8-$arch g++-8-$arch libc6-dev-arm64-cross >/dev/null
    for t in gcc g++; do ln -s /usr/bin/$arch-$t-8 /usr/local/bin/$arch-$t; done
    ;;
esac
RUN
COPY --from=rust /usr/local/rustup /usr/local/rustup
COPY --from=rust /usr/local/cargo /usr/local/cargo
COPY --from=qemu /usr/bin/qemu-aarch64 /usr/local/bin/
ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo PATH=/usr/local/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
WORKDIR /build
COPY . .
ARG KALKIDB_COMMIT
# (the secret is for networks whose proxy signs with an authority of its own: tools/package.sh gives it if SSL_CERT_FILE is set)
RUN --mount=type=secret,id=ca --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/build/target,id=kalkidb-$FOR <<'RUN'
set -eu
[ ! -e /run/secrets/ca ] || export SSL_CERT_FILE=/run/secrets/ca CARGO_HTTP_CAINFO=/run/secrets/ca
strip=strip
v=$(echo "$FOR" | tr a-z- A-Z_)
case "$FOR" in
*-musl) export "CC_$(echo "$FOR" | tr - _)=musl-gcc" ;;
"$(uname -m)"-*) ;;
*)
    arch=${FOR%%-*}-linux-gnu
    strip=$arch-strip
    export "CARGO_TARGET_${v}_LINKER=$arch-gcc" RUN="qemu-${FOR%%-*} -L /usr/$arch"
    ;;
esac
rustup target add "$FOR"
rustup component add llvm-tools
TARGET=$FOR tools/tuned.sh
mkdir -p /out/licenses
$strip --strip-debug -o /out/kalkidb target/tuned/kalkidb
# their licenses want to be passed on with the program
cargo tree --locked --target "$FOR" -e normal --prefix none -f '{p}' | sed -n 's/^\([^ ]*\) v\([^ ]*\).*/\1-\2/p' | sort -u | grep -v '^kalkidb' | while read -r crate; do
    for dir in "$CARGO_HOME"/registry/src/*/"$crate"; do
        (cd "$dir" && find . -maxdepth 3 -type f \( -iname 'license*' -o -iname 'copying*' -o -iname 'copyright*' -o -iname 'notice*' \)) | while read -r f; do
            cp "$dir/$f" "/out/licenses/$crate-$(echo "${f#./}" | tr / -)"
        done
    done
done
case "$FOR" in *-musl) cp /usr/share/doc/musl-dev/copyright /out/licenses/musl-copyright ;; esac
RUN
FROM scratch
COPY --from=build /out /
