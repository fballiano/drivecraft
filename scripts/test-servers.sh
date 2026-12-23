#!/bin/bash
# Runs the scenarios of crates/core/tests/sync/accounts.rs with real servers
# in Docker. It needs no account.
#
#   scripts/test-servers.sh                      # all, at the same time
#   scripts/test-servers.sh nextcloud|sftp|s3    # one
#   scripts/test-servers.sh unpack <file> <server>  # with the test program of
#                                      # scripts/test-accounts.sh pack (CI)
#
# Each server is new and empty, listens only on this computer, and goes at the
# end. The passwords are made for one run. The images have no fixed version: the
# tests must fail when a server changes.
set -euo pipefail
cd "$(dirname "$0")/.."
# An option of the user could point to a different server.
for name in $(compgen -e RCLONE_ || true); do unset "$name"; done

program=
if [ "${1:-}" = unpack ]; then
  tar -xzf "$2"
  program=$(cat test-program-path)
  shift 2
fi

if [ $# -eq 0 ]; then
  cargo test --locked --quiet -p drivecraft-core --test sync --no-run
  logs=$(mktemp -d)
  trap 'rm -rf "$logs"' EXIT
  for server in nextcloud sftp s3; do
    "$0" "$server" >"$logs/$server" 2>&1 && touch "$logs/$server.ok" &
  done
  wait
  failed=0
  for server in nextcloud sftp s3; do
    echo "=== $server"
    if [ -e "$logs/$server.ok" ]; then
      grep -E "^test |^Server|^::warning" "$logs/$server"
    else
      cat "$logs/$server"
      failed=1
    fi
  done
  exit "$failed"
fi

server=$1
work=$(mktemp -d)
container=
clean() {
  [ -z "$container" ] || docker rm -f -v "$container" >/dev/null 2>&1 ||
    echo "::warning::The container $container stays. Remove it: docker rm -f -v $container" >&2
  rm -rf "$work"
}
trap clean EXIT
fail() {
  echo "$1" >&2
  [ -z "$container" ] || docker logs --tail 40 "$container" >&2 || true
  exit 1
}
secret=$(openssl rand -hex 16)
rclone() {
  # The bundled one, after its build.
  "$bundled" --config "$work/rclone.conf" "$@"
}
bundle_dirs() {
  cargo build --locked --quiet -p drivecraft-rclone-bundle --message-format=json |
    sed -n 's/.*"out_dir":"\([^"]*rclone-bundle[^"]*\)".*/\1/p'
}
bundle=target/debug/build
[ -n "$program" ] || bundle=$(bundle_dirs | tail -1)
bundled=$(find "$bundle" -path '*rclone-bundle*' -name rclone -type f | head -1)
[ -x "$bundled" ] || fail "The bundled rclone is missing."
start() {
  # start <port in the container> <arguments of docker run>...
  local inside=$1
  shift
  container=$(docker run -d -p "127.0.0.1::$inside" "$@")
  port=$(docker port "$container" "$inside" | head -1 | sed 's/.*://')
}

# The options are the ones of DriveCraft (providers.rs and the sign-in).
umask 077
case "$server" in
  nextcloud)
    start 80 -e SQLITE_DATABASE=nextcloud -e NEXTCLOUD_ADMIN_USER=tester \
      -e "NEXTCLOUD_ADMIN_PASSWORD=$secret" nextcloud:latest
    cat >"$work/rclone.conf" <<END
[nextcloud]
type = webdav
vendor = nextcloud
url = http://localhost:$port/remote.php/dav/files/tester
user = tester
pass = $(printf '%s' "$secret" | "$bundled" obscure -)
END
    ;;
  sftp)
    ssh-keygen -q -t ed25519 -N "" -f "$work/key"
    start 2222 -e USER_NAME=tester -e "PUBLIC_KEY=$(cat "$work/key.pub")" \
      linuxserver/openssh-server:latest
    cat >"$work/rclone.conf" <<END
[sftp]
type = sftp
host = localhost
port = $port
user = tester
key_file = $work/key
END
    ;;
  s3)
    start 9000 -e MINIO_ROOT_USER=tester -e "MINIO_ROOT_PASSWORD=$secret" \
      cgr.dev/chainguard/minio:latest server /data
    cat >"$work/rclone.conf" <<END
[s3]
type = s3
provider = Other
endpoint = http://localhost:$port
access_key_id = tester
secret_access_key = $secret
no_check_bucket = true
END
    ;;
  *)
    echo "Use: $0 [nextcloud|sftp|s3]" >&2
    exit 2
    ;;
esac

# For S3, this is the bucket. DriveCraft never makes one.
ready=
for _ in $(seq 60); do
  if rclone mkdir --s3-no-check-bucket=false --retries 1 --low-level-retries 1 \
    "$server:drivecraft-ci" 2>"$work/error" &&
    rclone lsf "$server:drivecraft-ci" >/dev/null 2>>"$work/error"; then
    ready=1
    break
  fi
  sleep 1
done
[ -n "$ready" ] || {
  tail -3 "$work/error" >&2
  fail "The server did not start."
}
echo "Server $server: $(docker inspect -f '{{.Config.Image}}' "$container") is ready."

name=DRIVECRAFT_TEST_ACCOUNT_$(echo "$server" | tr '[:lower:]' '[:upper:]')
export "$name=$(cat "$work/rclone.conf")"
run() {
  if [ -n "$program" ]; then
    "$program" "$@"
  else
    cargo test --locked --quiet -p drivecraft-core --test sync -- "$@"
  fi
}
# At the same time: each scenario has its own folder, and this server has no
# limit for requests, as a real account has.
run "accounts::real_${server}::" --format pretty | tee "$work/output" ||
  fail "A scenario failed."
# An old test program can have no scenario for this server.
grep -qE '^test result: ok\. [1-9]' "$work/output" || fail "No scenario ran."
