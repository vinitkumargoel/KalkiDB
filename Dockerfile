# syntax=docker/dockerfile:1
# The server in a small image, without a shell or a package manager. docs/docker.md says how to run it and why it is made this way.
# The digests fix the exact images, so that a build next month is made with the same; .github/dependabot.yml proposes newer ones.

FROM rust:1.100-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e AS build
WORKDIR /build
COPY . .
# what --version says: docs/docker.md gives it
ARG KALKIDB_COMMIT
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/build/target <<'RUN'
set -eu
# x86_64-linux-gnu or aarch64-linux-gnu
lib=usr/lib/$(uname -m)-linux-gnu
mkdir -p out/usr/bin out/$lib out/usr/share/doc/kalkidb out/data
# tuned for what applications do most, which takes two builds. What the training counts differs a little each time, and so does the program
rustup component add llvm-tools
tools/tuned.sh
# the names of functions stay, for the traces of a crash
strip --strip-debug -o out/usr/bin/kalkidb target/tuned/kalkidb
rustc --edition 2024 -O -C panic=abort -C strip=symbols -o out/usr/bin/kalkidb-health docker/health.rs
# the one library that the server needs and the image below doesn't have
cp -L /$lib/libgcc_s.so.1 out/$lib/
cp LICENSE src/types/*LICENSE.txt src/doors/web/inter-LICENSE.txt out/usr/share/doc/kalkidb/
cp src/language/stem/LICENSE out/usr/share/doc/kalkidb/stem-LICENSE.txt
RUN

# Debian 13 with nothing but glibc, time zones and certificate authorities
FROM gcr.io/distroless/base-nossl-debian13:nonroot@sha256:a6d287ece9070d33e24682f426e24c95f3ee30ca5a5ffc0826d6be87aba0441b
LABEL org.opencontainers.image.title="KalkiDB" \
      org.opencontainers.image.description="A small, fast database that speaks MongoDB's protocol" \
      org.opencontainers.image.source="https://github.com/vinitkumargoel/kalkidb" \
      org.opencontainers.image.licenses="Apache-2.0"
COPY --from=build /build/out/usr /usr
# a new volume takes over the owner of this directory
COPY --from=build --chown=65532:65532 /build/out/data /data
USER 65532:65532
WORKDIR /data
VOLUME /data
EXPOSE 27017 28017
STOPSIGNAL SIGTERM
# a start reads all data, so it may take a while
HEALTHCHECK --interval=30s --timeout=6s --retries=3 --start-period=10m --start-interval=2s CMD ["/usr/bin/kalkidb-health"]
# What a container can't do without is fixed here, so that nobody loses data or opens the database to all by leaving it out.
# The arguments of `docker run` are added to it.
ENTRYPOINT ["/usr/bin/kalkidb", "--dbpath", "/data", "--bind_ip", "0.0.0.0", "--auth"]
