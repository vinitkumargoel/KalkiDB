#!/bin/bash
# Fetches the libraries and builds all nine services; programs go to $FOOD_BIN (/tmp/bin). Needs the nine toolchains, libmongoc-dev, and PHP's mongodb and bcmath extensions.
cd $(dirname $(readlink -f $0)); B=${FOOD_BIN:-/tmp/bin}; mkdir -p $B
( [ -x /tmp/venv/bin/python3 ] || { python3 -m venv /tmp/venv && /tmp/venv/bin/pip -q install -r python/requirements.txt; } ) &
( cd node && [ -d node_modules ] || npm ci --silent ) & ( cd go && go build -o $B/food-go . ) & ( cd java && mvn -q package 2>&1 | grep ERROR ) &
( cd csharp && DOTNET_CLI_TELEMETRY_OPTOUT=1 dotnet publish -c Release -o $B/cs --artifacts-path /tmp/csart 2>&1 | grep error ) & ( cd php && [ -d vendor ] || composer install -q ) &
( cd ruby && BUNDLE_PATH=${GEMS:-/tmp/gems} bundle install --quiet ) & ( cd rust && CARGO_TARGET_DIR=/tmp/rust cargo build -q --release ) & ( gcc -O2 -w -o $B/food-c c/service.c $(pkg-config --cflags --libs libmongoc-1.0) -lpthread -lm ) &
wait; echo built
