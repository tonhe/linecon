#!/bin/sh
# Checks saved passwords against a real gnome-keyring, on its own D-Bus session in
# a container with no network. It never sees the desktop's own keyring.
#
# usage: tests/secret-service/run.sh
set -eu
cd "$(dirname "$0")/../.."

test_binary=$(cargo test --color never --locked -p linecon-config --test secret_service --no-run 2>&1 |
    tee /dev/stderr | sed -n 's/^ *Executable.*(\(.*\))$/\1/p')
[ -x "$test_binary" ] || { echo "no test binary was built" >&2; exit 1; }

docker build -q -t linecon-secret-service tests/secret-service >/dev/null
docker run --rm -i --network none -e LINECON_THROWAWAY_KEYRING=1 \
    -v "$(realpath "$test_binary"):/secret_service:ro" \
    linecon-secret-service timeout 120 dbus-run-session -- sh -eu -c '
        printf throwaway | gnome-keyring-daemon --unlock --components=secrets >/dev/null
        /secret_service --ignored --test-threads=1
    '
