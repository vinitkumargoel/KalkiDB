#!/bin/sh
# Copies the licenses of the crates in the program, which want to be passed on with it.
# usage: installer/licenses.sh <Rust's name of the target> <directory>
set -eu
mkdir -p "$2"
cargo tree --locked --target "$1" -e normal --prefix none -f '{p}' | sed -n 's/^\([^ ]*\) v\([^ ]*\).*/\1-\2/p' | sort -u | grep -v '^kalkidb' | while read -r crate; do
    for dir in "$CARGO_HOME"/registry/src/*/"$crate"; do
        (cd "$dir" && find . -maxdepth 3 -type f \( -iname 'license*' -o -iname 'copying*' -o -iname 'copyright*' -o -iname 'notice*' \)) | while read -r f; do
            cp "$dir/$f" "$2/$crate-$(echo "${f#./}" | tr / -)"
        done
    done
done
