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
# Some crates only name their license. Most of these can be had under Apache 2.0, whose text others bring. For the rest the text may be in
# another crate of the same repository
all=$(cargo tree --locked --target "$1" -e normal --prefix none -f '{p}|{l}|{r}' | sed -n 's/^\([^ ]*\) v\([^ |]*\)[^|]*|\(.*\)$/\1-\2|\3/p' | sort -u | grep -v '^kalkidb')
beside() { # <repository> <license>: a text of a crate that has both
    echo "$all" | while IFS='|' read -r other license home; do
        [ "$home|$license" = "$1|$2" ] && [ -n "$home" ] || continue
        for f in "$to/$other"-*; do [ ! -e "$f" ] || { echo "$f"; return; }; done
    done
}
to=$2
text=$(grep -l "Version 2.0, January 2004" "$2"/*LICENSE-APACHE* | head -n 1)
echo "$all" | while IFS='|' read -r crate license home; do
    set -- "$1" "$2" "$2/$crate"-*
    [ ! -e "$3" ] || continue
    case "$license" in
        *Apache-2.0*) { echo "$crate, $home"; echo "License: $license"; echo; cat "$text"; } >"$2/$crate-LICENSE.txt" ;;
        *) f=$(beside "$home" "$license"); [ -z "$f" ] || { cp "$f" "$to/$crate-LICENSE"; continue; }
           echo "licenses.sh: $crate ($license) brings no text of its license" >&2; exit 1 ;;
    esac
done
