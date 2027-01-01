# syntax=docker/dockerfile:1
# Builds the program for Windows and macOS, on Linux: tools/package.sh runs this and packs what comes out.
#   --build-arg FOR=x86_64-pc-windows-gnu
#   --build-arg FOR=aarch64-apple-darwin    Apple silicon
#   --build-arg FOR=x86_64-apple-darwin     Macs with an Intel processor
# These are not tuned as the builds for Linux are, because that runs the program, and here is neither Windows nor macOS.

FROM rust:1.101-slim-trixie@sha256:80ef3a39857119e38e07dec5b547e64e0834a0454a94786fd3b4addf82d18f97 AS build
RUN apt-get update -qq && apt-get install -qq --no-install-recommends gcc-mingw-w64-x86-64 g++-mingw-w64-x86-64 python3-pip >/dev/null
RUN --mount=type=secret,id=ca <<'RUN'
set -eu
[ ! -e /run/secrets/ca ] || export PIP_CERT=/run/secrets/ca
# Zig brings what is needed to link for macOS
pip install -q --no-cache-dir --break-system-packages --root-user-action ignore ziglang==0.17.1 cargo-zigbuild==0.25.1
RUN
WORKDIR /build
COPY . .
ARG FOR
ARG KALKIDB_COMMIT
RUN --mount=type=secret,id=ca --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/build/target,id=kalkidb-$FOR <<'RUN'
set -eu
[ ! -e /run/secrets/ca ] || export SSL_CERT_FILE=/run/secrets/ca CARGO_HTTP_CAINFO=/run/secrets/ca
rustup target add "$FOR"
mkdir -p /out
case "$FOR" in
*-windows-gnu)
    cargo build --release --locked --target "$FOR"
    x86_64-w64-mingw32-strip --strip-debug -o /out/kalkidb.exe "target/$FOR/release/kalkidb.exe"
    installer/licenses.sh "$FOR" /out/licenses
    cp /usr/share/doc/mingw-w64-x86-64-dev/copyright /out/licenses/mingw-w64-copyright
    ;;
*-apple-darwin)
    # (not stripped: Apple silicon only runs signed programs, and that would break the signature that the linker makes)
    MACOSX_DEPLOYMENT_TARGET=14.4 cargo zigbuild --release --locked --target "$FOR"
    cp "target/$FOR/release/kalkidb" /out/
    installer/licenses.sh "$FOR" /out/licenses
    ;;
*) echo "no such system: $FOR" >&2; exit 1 ;;
esac
RUN
FROM scratch
COPY --from=build /out /
