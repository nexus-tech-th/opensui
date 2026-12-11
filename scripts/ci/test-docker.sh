#!/usr/bin/env bash
# End-to-end hardened Docker build and runtime smoke test for OpenSUI.
#
# Usage:
#   scripts/ci/test-docker.sh [--image <tag>] [--keep-image]
#
# When --image (or OPENSUI_DOCKER_IMAGE) is omitted, this script builds the image
# from the repository root into a temporary tag and removes that tag on exit.
set -euo pipefail

ROOT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
cd "$ROOT_DIR"

IMAGE_TAG=${OPENSUI_DOCKER_IMAGE:-}
KEEP_IMAGE=0
BUILT_IMAGE=""
CONTAINER_NAME=""
BRIDGE_CONTAINER_NAME=""
DATA_VOL=""
HOME_VOL=""

usage() {
    cat <<'EOF'
Usage: scripts/ci/test-docker.sh [--image <tag>] [--keep-image]

Options:
  --image <tag>   Test an existing Docker image tag instead of running docker build.
  --keep-image    Keep the temporary image tag if this script built it.
  -h, --help      Show this help message.
EOF
}

fail() {
    printf 'docker-smoke: error: %s\n' "$*" >&2
    exit 1
}

need_command() {
    command -v "$1" >/dev/null 2>&1 || fail "required command '$1' is missing"
}

dump_container_logs() {
    local name=$1
    if [[ -n "$name" ]]; then
        printf 'docker-smoke: logs from container %s:\n' "$name" >&2
        docker logs "$name" >&2 || true
    fi
}

cleanup() {
    local status=$?
    set +e
    if [[ -n "$CONTAINER_NAME" ]]; then
        docker rm -f "$CONTAINER_NAME" >/dev/null 2>&1 || true
    fi
    if [[ -n "$BRIDGE_CONTAINER_NAME" ]]; then
        docker rm -f "$BRIDGE_CONTAINER_NAME" >/dev/null 2>&1 || true
    fi
    if [[ -n "$DATA_VOL" ]]; then
        docker volume rm -f "$DATA_VOL" >/dev/null 2>&1 || true
    fi
    if [[ -n "$HOME_VOL" ]]; then
        docker volume rm -f "$HOME_VOL" >/dev/null 2>&1 || true
    fi
    if [[ -n "$BUILT_IMAGE" && "$KEEP_IMAGE" -eq 0 ]]; then
        docker image rm -f "$BUILT_IMAGE" >/dev/null 2>&1 || true
    fi
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

while [[ $# -gt 0 ]]; do
    case "$1" in
        --image)
            [[ $# -ge 2 ]] || fail "--image requires a tag argument"
            IMAGE_TAG=$2
            shift 2
            ;;
        --keep-image)
            KEEP_IMAGE=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            fail "unknown argument: $1"
            ;;
    esac
done

need_command docker
need_command curl
need_command grep
need_command timeout

docker info >/dev/null 2>&1 || fail "docker daemon is not reachable (check docker service/permissions)"

docker compose config --quiet || fail "docker compose config validation failed"
printf 'docker-smoke: docker compose config validated\n'

SUFFIX="$$-$(date +%s)"
if [[ -z "$IMAGE_TAG" ]]; then
    IMAGE_TAG="opensui:ci-smoke-$SUFFIX"
    BUILT_IMAGE="$IMAGE_TAG"
    printf 'docker-smoke: building image %s from %s\n' "$IMAGE_TAG" "$ROOT_DIR"
    timeout --kill-after=30s 2400 docker build -t "$IMAGE_TAG" . ||
        fail "docker build failed or timed out"
else
    docker image inspect "$IMAGE_TAG" >/dev/null 2>&1 ||
        fail "docker image '$IMAGE_TAG' does not exist locally"
    printf 'docker-smoke: using existing image %s\n' "$IMAGE_TAG"
fi

# Verify image metadata (non-root user, OCI labels, and healthcheck).
image_meta=$(docker image inspect "$IMAGE_TAG" --format '{{.Config.User}}|{{index .Config.Labels "org.opencontainers.image.source"}}|{{index .Config.Labels "org.opencontainers.image.licenses"}}|{{if .Config.Healthcheck}}{{join .Config.Healthcheck.Test " "}}{{end}}') ||
    fail "failed to inspect image metadata for $IMAGE_TAG"
IFS='|' read -r img_user img_source img_license img_healthcheck <<<"$image_meta"
[[ "$img_user" == "opensui" || "$img_user" == "10001" || "$img_user" == "10001:10001" ]] ||
    fail "expected non-root image user 'opensui' or '10001', got '$img_user'"
[[ "$img_source" == "https://github.com/nexus-tech-th/opensui" ]] ||
    fail "unexpected OCI source label: '$img_source'"
[[ "$img_license" == "MIT" ]] ||
    fail "unexpected OCI license label: '$img_license'"
grep -q 'http://127.0.0.1:4310/health' <<<"$img_healthcheck" ||
    fail "missing /health HEALTHCHECK in image config: '$img_healthcheck'"
printf 'docker-smoke: verified image user, OCI labels, and HEALTHCHECK\n'

DATA_VOL="opensui-smoke-data-$SUFFIX"
HOME_VOL="opensui-smoke-home-$SUFFIX"
CONTAINER_NAME="opensui-smoke-$SUFFIX"
docker volume create "$DATA_VOL" >/dev/null
docker volume create "$HOME_VOL" >/dev/null

# Phase 1: Default loopback CMD under exact docker-compose.yml hardening flags.
docker run -d \
    --name "$CONTAINER_NAME" \
    --init \
    --read-only \
    --cap-drop=ALL \
    --security-opt=no-new-privileges:true \
    --tmpfs "/tmp:rw,nosuid,nodev,mode=1777,size=1g" \
    -e OPENSUI_DATA_DIR=/data \
    -e HOME=/home/opensui \
    -e TMPDIR=/tmp \
    -v "$DATA_VOL:/data" \
    -v "$HOME_VOL:/home/opensui" \
    "$IMAGE_TAG" >/dev/null

health_json=""
for ((attempt = 0; attempt < 150; attempt++)); do
    running=$(docker inspect -f '{{.State.Running}}' "$CONTAINER_NAME" 2>/dev/null || echo false)
    if [[ "$running" != "true" ]]; then
        dump_container_logs "$CONTAINER_NAME"
        fail "container exited before /health became ready"
    fi
    if health_json=$(docker exec "$CONTAINER_NAME" curl -fsS --connect-timeout 1 --max-time 2 http://127.0.0.1:4310/health 2>/dev/null); then
        break
    fi
    sleep 0.2
done
[[ -n "$health_json" ]] || {
    dump_container_logs "$CONTAINER_NAME"
    fail "timed out waiting for container /health endpoint"
}
grep -q '"status":"ok"' <<<"$health_json" || fail "unexpected /health payload: $health_json"
grep -q '"service":"opensui-server"' <<<"$health_json" || fail "unexpected /health service: $health_json"
printf 'docker-smoke: default loopback /health returned 200 OK\n'

container_uid=$(docker exec "$CONTAINER_NAME" id -u)
[[ "$container_uid" == "10001" ]] || fail "expected container UID 10001, got '$container_uid'"

readonly_rootfs=$(docker inspect -f '{{.HostConfig.ReadonlyRootfs}}' "$CONTAINER_NAME")
[[ "$readonly_rootfs" == "true" ]] || fail "expected HostConfig.ReadonlyRootfs=true, got '$readonly_rootfs'"
root_mount_opts=$(docker exec "$CONTAINER_NAME" awk '$5 == "/" { print $6; exit }' /proc/1/mountinfo)
case ",$root_mount_opts," in
    *,ro,*) ;;
    *) fail "expected container root mount in /proc/1/mountinfo to be read-only (ro), got '$root_mount_opts'" ;;
esac

root_html=$(docker exec "$CONTAINER_NAME" curl -fsS --connect-timeout 2 --max-time 5 http://127.0.0.1:4310/) ||
    fail "GET / inside container failed"
grep -qi '<html' <<<"$root_html" || fail "GET / did not return HTML"
grep -qE 'id="?root"?' <<<"$root_html" || fail "GET / did not contain embedded Web UI root mount"
printf 'docker-smoke: embedded Web UI HTML verified inside container\n'

data_mode=$(docker exec "$CONTAINER_NAME" stat -c '%a' /data)
[[ "$data_mode" == "700" ]] || fail "expected /data mode 700, got '$data_mode'"

token_mode=$(docker exec "$CONTAINER_NAME" stat -c '%a' /data/daemon.token)
[[ "$token_mode" == "600" ]] || fail "expected /data/daemon.token mode 600, got '$token_mode'"

token_len=$(docker exec "$CONTAINER_NAME" sh -c 'tr -d "\r\n" </data/daemon.token | wc -c')
[[ "$token_len" == "64" ]] || fail "expected 64-char daemon.token, got length '$token_len'"

docker exec "$CONTAINER_NAME" test -s /data/state.sqlite ||
    fail "/data/state.sqlite was not created or is empty"
printf 'docker-smoke: /data state.sqlite and 0600 daemon.token verified\n'

unauth_code=$(docker exec "$CONTAINER_NAME" curl -sS --connect-timeout 2 --max-time 5 -o /dev/null -w '%{http_code}' http://127.0.0.1:4310/api/agents)
[[ "$unauth_code" == "401" ]] || fail "expected unauthenticated /api/agents to return 401, got '$unauth_code'"

auth_code=$(docker exec "$CONTAINER_NAME" sh -c '
    token=$(tr -d "\r\n" </data/daemon.token)
    printf "header = \"Authorization: Bearer %s\"\n" "$token" |
        curl -sS --connect-timeout 2 --max-time 5 -K - -o /dev/null -w "%{http_code}" http://127.0.0.1:4310/api/agents
')
[[ "$auth_code" == "200" ]] || fail "expected authenticated /api/agents to return 200, got '$auth_code'"
printf 'docker-smoke: bearer authorization boundary verified\n'

docker stop --time 10 "$CONTAINER_NAME" >/dev/null ||
    fail "docker stop timed out on default container"
exit_code=$(docker inspect -f '{{.State.ExitCode}}' "$CONTAINER_NAME")
[[ "$exit_code" == "0" ]] || {
    dump_container_logs "$CONTAINER_NAME"
    fail "expected clean exit code 0 after SIGTERM stop, got '$exit_code'"
}
docker rm "$CONTAINER_NAME" >/dev/null
CONTAINER_NAME=""
printf 'docker-smoke: graceful shutdown with --init passed (exit 0)\n'

# Phase 2: Reverse-proxy / bridge port publish mode + PID 1 SIGTERM without --init,
# reusing the persisted /data volume from Phase 1. Let Docker assign an ephemeral
# loopback port to avoid a TOCTOU port race on the host.
BRIDGE_CONTAINER_NAME="opensui-smoke-bridge-$SUFFIX"
docker run -d \
    --name "$BRIDGE_CONTAINER_NAME" \
    --read-only \
    --cap-drop=ALL \
    --security-opt=no-new-privileges:true \
    --tmpfs "/tmp:rw,nosuid,nodev,mode=1777,size=1g" \
    -e OPENSUI_DATA_DIR=/data \
    -e HOME=/home/opensui \
    -e TMPDIR=/tmp \
    -p "127.0.0.1::4310" \
    -v "$DATA_VOL:/data" \
    -v "$HOME_VOL:/home/opensui" \
    "$IMAGE_TAG" \
    serve --bind 0.0.0.0:4310 --allow-remote >/dev/null

port_mapping=$(docker port "$BRIDGE_CONTAINER_NAME" 4310/tcp | head -n 1) ||
    fail "failed to query Docker-assigned host port for bridge container"
HOST_PORT=${port_mapping##*:}
[[ "$HOST_PORT" =~ ^[0-9]+$ ]] || fail "unexpected docker port mapping: '$port_mapping'"

host_health=""
for ((attempt = 0; attempt < 150; attempt++)); do
    running=$(docker inspect -f '{{.State.Running}}' "$BRIDGE_CONTAINER_NAME" 2>/dev/null || echo false)
    if [[ "$running" != "true" ]]; then
        dump_container_logs "$BRIDGE_CONTAINER_NAME"
        fail "bridge container exited before /health became ready"
    fi
    if host_health=$(curl -fsS --connect-timeout 1 --max-time 2 "http://127.0.0.1:${HOST_PORT}/health" 2>/dev/null); then
        break
    fi
    sleep 0.2
done
[[ -n "$host_health" ]] || {
    dump_container_logs "$BRIDGE_CONTAINER_NAME"
    fail "timed out waiting for host-published /health on 127.0.0.1:${HOST_PORT}"
}
grep -q '"status":"ok"' <<<"$host_health" || fail "unexpected host /health payload: $host_health"

host_root_html=$(curl -fsS --connect-timeout 2 --max-time 5 "http://127.0.0.1:${HOST_PORT}/") ||
    fail "host GET http://127.0.0.1:${HOST_PORT}/ failed"
grep -qi '<html' <<<"$host_root_html" || fail "host GET / did not return HTML"
grep -qE 'id="?root"?' <<<"$host_root_html" || fail "host GET / did not contain embedded Web UI root mount"

docker stop --time 10 "$BRIDGE_CONTAINER_NAME" >/dev/null ||
    fail "docker stop timed out on PID 1 bridge container without --init"
bridge_exit_code=$(docker inspect -f '{{.State.ExitCode}}' "$BRIDGE_CONTAINER_NAME")
[[ "$bridge_exit_code" == "0" ]] || {
    dump_container_logs "$BRIDGE_CONTAINER_NAME"
    fail "expected PID 1 clean exit code 0 after SIGTERM stop, got '$bridge_exit_code'"
}
docker rm "$BRIDGE_CONTAINER_NAME" >/dev/null
BRIDGE_CONTAINER_NAME=""
printf 'docker-smoke: bridge mode, host Web UI reachability, and PID 1 SIGTERM shutdown passed\n'

printf 'docker-smoke: all hardened container checks passed\n'
