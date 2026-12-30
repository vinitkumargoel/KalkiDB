#!/bin/bash
# app.sh up <name> <database port> <web port> [docker options]   runs Appsmith's official image, v2.8.4, on the replica set at that port, with a Redis of its own.
# It takes the web port and the five after it. The image's web server and its own MongoDB are left out: they are not what is tested.
# app.sh down <name>
set -e
case $1 in
  up)
    name=$2 db=$3 web=$4; shift 4
    docker run -d --name $name-redis --network host redis:7 --port $((web+1)) --save "" >/dev/null
    env="-e TMP=/tmp -e APPSMITH_GIT_ROOT=/tmp/git -e APPSMITH_ENCRYPTION_PASSWORD=password -e APPSMITH_ENCRYPTION_SALT=salt -e APPSMITH_RTS_PORT=$((web+2)) -e APPSMITH_ENVFILE_PATH=/tmp/docker.env -e APPSMITH_DISABLE_TELEMETRY=true -e APPSMITH_DISABLE_SSRF_FILTER=true"
    docker run -d --name $name --network host $env -e APPSMITH_REDIS_URL=redis://127.0.0.1:$((web+1)) \
      -e "APPSMITH_DB_URL=mongodb://127.0.0.1:$db/appsmith?replicaSet=rs0" -e APPSMITH_ALLOW_INSECURE_ORIGIN_BASED_LINKS=true "$@" --entrypoint bash appsmith/appsmith-ce:v2.8.4 -c "
        touch /tmp/docker.env; (cd /opt/appsmith/rts && node bundle/server.js >/tmp/rts.log 2>&1 &)
        cd /opt/appsmith/server/mongo; exec java -Dappsmith.git.root=/tmp/git \$APPSMITH_JAVA_ARGS --add-opens java.base/java.lang=ALL-UNNAMED --add-opens java.base/java.time=ALL-UNNAMED --add-opens java.base/java.nio=ALL-UNNAMED \
          --add-opens java.base/java.util=ALL-UNNAMED -Dserver.port=$web -Dlogging.level.root=warn -Dlogging.level.com.appsmith=warn -jar server.jar" >/dev/null
    for i in $(seq 90); do curl -sf 127.0.0.1:$web/api/v1/health >/dev/null && { echo "$name ready after ${i} s"; exit; }; sleep 1; done; docker logs --tail 30 $name; exit 1 ;;
  down) docker rm -f $2 $2-redis >/dev/null ;;
esac
