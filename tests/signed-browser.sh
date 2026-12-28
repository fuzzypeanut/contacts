#!/usr/bin/env bash
# Sourced only by the isolated browser test branch in tests/run.sh.
# A fresh test publisher signs the real module and image digest. The test host
# reads the verified package and runs the production Shell, with local fixtures
# for session, catalog and appearance. Nothing is published or host-bound.
set -euo pipefail
: "${FP_TEST_DIST:?Set FP_TEST_DIST to the Contacts web module directory}"
: "${FP_TEST_SHELL_WEB_IMAGE:?Set FP_TEST_SHELL_WEB_IMAGE to the Shell web build stage}"
: "${FP_TEST_BROWSER_IMAGE:?Set FP_TEST_BROWSER_IMAGE to the platform Playwright image}"
mkdir "$root/shell" "$root/signed"
cid=$(docker create --network none "$FP_TEST_SHELL_WEB_IMAGE" true)
docker cp "$cid:/work/components/shell/dist/." "$root/shell/"
docker rm "$cid" >/dev/null
# A local image has a repository digest only with the containerd image store. Its ID is a digest in every store.
image=$(docker image inspect "$contacts" --format '{{.Id}}')
[[ "$image" == sha256:* ]]
docker run --rm --network none -v "$PWD:/contacts:ro" -v "$FP_TEST_DIST:/dist:ro" -v "$root/signed:/signed" \
    "$python" sh -ec '
    python -B /contacts/tools/package.py keygen --key /tmp/test.key --public-key /tmp/test.pub >/dev/null
    python -B /contacts/tools/package.py package --image "ghcr.io/fuzzypeanut/contacts@$1" --frontend /dist/main.js \
        --version 1.0.0-dev.31 --key /tmp/test.key --key-id org.fuzzypeanut.fixture-key --out /signed/package
    python -B /contacts/tools/package.py verify --package /signed/package --public-key /tmp/test.pub' sh "$image"
docker run -d --name "$project-browser-fixture" --network "${project}_postgres" --user 999:999 \
    -v "$root/client:/fixture" -v "$PWD/tests:/tests:ro" -v "$root/shell:/shell:ro" \
    -v "$root/signed/package:/package:ro" "$python" python -Bu /tests/crud.py browser_fixture >/dev/null
docker exec "$project-browser-fixture" python -c '
import socket, time
for _ in range(60):
    try:
        socket.create_connection(("127.0.0.1",18443),timeout=1).close()
        break
    except OSError:
        time.sleep(.5)
else:
    raise SystemExit("Browser fixture did not start")' || { docker logs "$project-browser-fixture"; exit 1; }
for workflow in browser browser-sharing browser-settings browser-source; do
    docker run --rm --network "container:$project-browser-fixture" \
        -v "$PWD/tests/$workflow.mjs:/fixture-test/$workflow.mjs:ro" --entrypoint node \
        "$FP_TEST_BROWSER_IMAGE" "/fixture-test/$workflow.mjs" --isolated || {
        docker logs --tail 400 "$project-browser-fixture"; exit 1;
    }
done
