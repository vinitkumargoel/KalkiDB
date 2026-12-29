#!/bin/sh
# Builds the server tuned for the work of tools/train.rs, as target/tuned/kalkidb: a first build counts which code runs how often,
# and the second one is laid out for that (profile-guided optimization). It takes about three times as long as `cargo build --release`.
# usage: tools/tuned.sh     (needs `rustup component add llvm-tools`)
# For another kind of machine: TARGET is Rust's name for it, and RUN the emulator that runs its programs here.
set -eu
cd "$(dirname "$0")/.."
host=$(rustc -vV | sed -n 's/^host: //p')
merge=$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-profdata
[ -x "$merge" ] || { echo "llvm-profdata is missing: rustup component add llvm-tools" >&2; exit 1; }
target=${TARGET:-$host}
out=$PWD/target/tuned
mkdir -p "$out"
rm -rf "$out/counts"

# with --target the flags are not for build.rs and the like, which would leave counts of their own
build() {
    RUSTFLAGS="${RUSTFLAGS:-} $2" cargo build --release --locked --target "$target" --target-dir "$out/$1"
}
build first "-Cprofile-generate=$out/counts"
rustc --edition 2024 -O -o "$out/train" tools/train.rs
first=$out/first/$target/release/kalkidb
if [ -n "${RUN:-}" ]; then
    printf '#!/bin/sh\nexec %s %s "$@"\n' "$RUN" "$first" >"$out/run"
    chmod +x "$out/run"
    first=$out/run
fi
"$out/train" "$first"
"$merge" merge -o "$out/counts.profdata" "$out/counts"
# cargo doesn't see when only the content of the profile is another
cargo clean --release -p kalkidb --target "$target" --target-dir "$out/second"
build second "-Cprofile-use=$out/counts.profdata"
cp "$out/second/$target/release/kalkidb" "$out/kalkidb"
echo "$out/kalkidb"
