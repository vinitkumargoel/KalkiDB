#!/bin/bash
# run.sh <language> <command> <uri> ...   starts the service of that language (see README.md for how they are built)
H=$(dirname $(readlink -f $0)); B=${FOOD_BIN:-/tmp/bin}; l=$1; shift
case $l in
 python) exec ${PYTHON:-/tmp/venv/bin/python3} $H/python/service.py "$@";;
 node) exec node $H/node/service.mjs "$@";;
 go) exec $B/food-go "$@";;
 java) exec java -cp "$H/java/target/classes:$H/java/target/dependency/*" Service "$@" 2> >(grep -v 'Picked up' >&2);;
 csharp) exec dotnet $B/cs/food.dll "$@";;
 php) exec php $H/php/service.php "$@";;
 ruby) export BUNDLE_GEMFILE=$H/ruby/Gemfile BUNDLE_PATH=${GEMS:-/tmp/gems}; exec bundle exec ruby -W0 $H/ruby/service.rb "$@";;
 rust) exec ${RUST_BIN:-/tmp/rust/release/food} "$@";;
 c) exec $B/food-c "$@";;
esac
