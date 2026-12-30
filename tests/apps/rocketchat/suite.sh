#!/bin/bash
# suite.sh <stack> <label> <source of Rocket.Chat 9.x> <test files...> : its own API tests; the results go to $WORK/out/<stack>-<label>.xml
S=$1; L=$2; SRC=$3; shift 3; WORK=${WORK:-/tmp/rocketchat}
docker run --rm --network "container:$S-ns" -v "$SRC:/rc" -v "$WORK/out:/out" -w /rc/apps/meteor \
  -e WEBHOOK_TEST_URL=http://httpbin.dev -e "MONGO_URL=mongodb://localhost:27017/rocketchat?replicaSet=rs0&directConnection=true" node:24-bookworm \
  node --test --experimental-test-isolation=none --test-concurrency=1 --test-timeout=10000 --require tsx --require ./tests/setup/chaiPlugins.ts --require ./tests/end-to-end/dumpLastRequestOnFailure.ts \
  --test-reporter=junit --test-reporter-destination="/out/$S-$L.xml" --test-reporter=spec --test-reporter-destination=stdout "$@" > "$WORK/out/$S-$L.log" 2>&1
grep '^ℹ' "$WORK/out/$S-$L.log"
