#!/usr/bin/env bash
# Run the release integration test on an isolated local image.
set -euo pipefail
umask 077
[[ $# == 2 && $1 =~ ^sha256:[a-f0-9]{64}$ && -x $2/test && -d $2/tests/fixtures ]] ||
    { echo 'Usage: probe-worker.sh IMAGE_ID ABSOLUTE_TEST_DIRECTORY' >&2; exit 64; }
docker run --rm --pull=never --network none --read-only --cap-drop ALL \
    --security-opt=no-new-privileges --pids-limit 1024 --memory 12g --cpus 6 \
    --tmpfs /tmp:rw,nosuid,nodev,size=1g --tmpfs /home/stratum:uid=65532,gid=65532 \
    --tmpfs /cache:rw,nosuid,nodev,exec,uid=65532,gid=65532,size=8g \
    --tmpfs /workspace:uid=65532,gid=65532 \
    --mount "type=bind,src=$(realpath -e "$2"),dst=/fixture,readonly" \
    -e HOME=/home/stratum -e CAD_TEST_OUTPUT=/cache/trial -w /fixture \
    --entrypoint /bin/bash "$1" -ec '
        test "$(id -u)" = 65532
        . /etc/stratum/toolchain.env
        stratum-cad stratum-info
        ./test --list --ignored | grep -q "^exercise_staged_engine: test$"
        timeout 600 ./test --ignored --nocapture
    '
