#!/bin/bash
# suite.sh <name> <database port> <redis port> [maven options, such as -Dtest=...]   runs Appsmith's own server tests against the replica set on that port.
# SOURCE is Appsmith's folder app/server, already built. Each run gets a copy of it and a /dev/shm of its own. The reports go to $OUT/<name>.
name=$1 port=$2 redis=$3; shift 3
export JAVA_HOME=${JAVA25:-/usr/lib/jvm/java-25-openjdk-amd64} ACTIVE_PROFILE=test APPSMITH_ENCRYPTION_PASSWORD=password APPSMITH_ENCRYPTION_SALT=salt APPSMITH_ENVFILE_PATH=/tmp/dummy-$name.env APPSMITH_VERBOSE_LOGGING_ENABLED=false
export APPSMITH_REDIS_URL=redis://127.0.0.1:$redis APPSMITH_DB_URL="mongodb://127.0.0.1:$port/${DB:-appsmith}?replicaSet=rs0"
# each group of tests expects an empty database: Spring picks a name for each
export SPRING_DATA_MONGODB_URI="mongodb://127.0.0.1:$port/t\${random.int[1000000000]}?replicaSet=rs0"; export SPRING_MONGODB_URI=$SPRING_DATA_MONGODB_URI
# the tests start a MongoDB of their own unless told not to
export SPRING_AUTOCONFIGURE_EXCLUDE=de.flapdoodle.embed.mongo.spring.autoconfigure.EmbeddedMongoAutoConfiguration
# the settings of git on this machine must not reach the tests
mkdir -p /tmp/no-home; export JAVA_TOOL_OPTIONS="$JAVA_TOOL_OPTIONS -Duser.home=/tmp/no-home"
SOURCE=${SOURCE:?the folder app/server of Appsmith}
OUT=${OUT:-/tmp/appsmith-out}; copy=$OUT/src-$name; mkdir -p "$OUT"
[ -d "$copy" ] || cp -r "$SOURCE" "$copy"
rm -rf "$copy/${MODULE:=appsmith-server}/target/surefire-reports"
unshare -m bash -c 'mount -t tmpfs shm /dev/shm; cd "$1"; shift; "$@"' _ "$copy" \
  mvn -B -Dmaven.repo.local=$HOME/.m2/repository surefire:test -pl $MODULE -Dspotless.check.skip -Dmaven.test.failure.ignore=true "$@" > "$OUT/$name.log" 2>&1
rm -rf "$OUT/$name"; cp -r "$copy/$MODULE/target/surefire-reports" "$OUT/$name"
grep -E "Tests run:.*Time|BUILD|ERROR.*COMPIL" "$OUT/$name.log" | tail -${TAIL:-2}; grep "Tests run:" "$OUT/$name.log" | tail -1
