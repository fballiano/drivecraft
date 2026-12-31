#!/bin/bash
# Runs the scenarios of crates/core/tests/sync/accounts.rs with real servers
# in Docker. It needs no account.
#
#   scripts/test-servers.sh                      # all, at the same time
#   scripts/test-servers.sh nextcloud|sftp|s3|smb    # one
#   scripts/test-servers.sh unpack <file> <server>  # with the test program of
#                                      # scripts/test-accounts.sh pack (CI)
#
# On Windows, `smb` uses the SMB server of Windows and not Docker: a new user and
# a new share (CI, it needs an administrator).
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
  for server in nextcloud sftp s3 smb; do
    "$0" "$server" >"$logs/$server" 2>&1 && touch "$logs/$server.ok" &
  done
  wait
  failed=0
  for server in nextcloud sftp s3 smb; do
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
new_shares=
new_user=
clean() {
  # Only what this run made.
  [ -z "$new_shares" ] || powershell -NoProfile -Command "Remove-SmbShare $new_shares -Force" ||
    echo "::warning::A share drivecraft-ci stays." >&2
  [ -z "$new_user" ] || powershell -NoProfile -Command 'Remove-LocalUser drivecraft-ci' ||
    echo "::warning::The user drivecraft-ci stays." >&2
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
bundled=$(find "$bundle" -path '*rclone-bundle*' -type f \
  \( -name rclone -o -name rclone.exe \) | head -1)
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
    # A refused key must not stop the other tests: they have the same address.
    mkdir -m 755 "$work/sshd"
    echo 'PerSourcePenalties no' >"$work/sshd/tests.conf"
    chmod 644 "$work/sshd/tests.conf"
    start 2222 -v "$work/sshd:/config/sshd/sshd_config.d:ro" \
      -e USER_NAME=tester -e "PUBLIC_KEY=$(cat "$work/key.pub")" \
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
  smb)
    port=445 user=tester
    if [ "${OS:-}" = Windows_NT ]; then
      user=drivecraft-ci
      # Windows wants letters of both cases in a password.
      secret="Aa1$secret"
      mkdir "$work/share"
      SECRET=$secret powershell -NoProfile -Command '
        $ErrorActionPreference = "Stop"
        $password = ConvertTo-SecureString $env:SECRET -AsPlainText -Force
        New-LocalUser drivecraft-ci -Password $password | Out-Null'
      new_user=1
      SHARE=$(cygpath -w "$work/share") powershell -NoProfile -Command '
        $ErrorActionPreference = "Stop"
        icacls $env:SHARE /grant "drivecraft-ci:(OI)(CI)M" | Out-Null
        New-SmbShare drivecraft-ci -Path $env:SHARE -ChangeAccess drivecraft-ci | Out-Null'
      new_shares=drivecraft-ci
      SHARE=$(cygpath -w "$work/share") powershell -NoProfile -Command '
        $ErrorActionPreference = "Stop"
        New-SmbShare drivecraft-ci-closed -Path $env:SHARE -NoAccess drivecraft-ci | Out-Null'
      new_shares=drivecraft-ci,drivecraft-ci-closed
    else
      # An image of our own: Debian and its samba package.
      image=$(docker build -q - <<'END'
FROM debian:stable-slim
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends samba >/dev/null \
  && useradd -M tester && mkdir /share && chown tester /share \
  && printf '%s\n' '[global]' 'map to guest = Never' '[drivecraft-ci]' 'path = /share' \
    'read only = no' 'valid users = tester' \
    '[drivecraft-ci-closed]' 'path = /share' 'valid users = nobody' >/etc/samba/smb.conf
CMD printf '%s\n%s\n' "$SECRET" "$SECRET" | smbpasswd -s -a tester && exec smbd -F --no-process-group
END
      )
      start 445 -e "SECRET=$secret" "$image"
    fi
    cat >"$work/rclone.conf" <<END
[smb]
type = smb
host = localhost
port = $port
user = $user
pass = $(printf '%s' "$secret" | "$bundled" obscure -)
END
    ;;
  *)
    echo "Use: $0 [nextcloud|sftp|s3|smb]" >&2
    exit 2
    ;;
esac

# For S3, this is the bucket, and for SMB the share (it is there already).
# DriveCraft never makes one.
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
if [ "$server" = nextcloud ]; then
  # A refused password must not make the other tests wait: they have the same
  # address.
  docker exec -u www-data "$container" php occ config:system:set \
    auth.bruteforce.protection.enabled --value=false --type=boolean >/dev/null
fi
[ -z "$container" ] || image=$(docker inspect -f '{{.Config.Image}}' "$container")
echo "Server $server: ${image:-Windows} is ready."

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
run "accounts::real_${server}::" "${server}::real_" --format pretty | tee "$work/output" ||
  fail "A scenario failed."
# An old test program can have no scenario for this server.
grep -qE '^test result: ok\. [1-9]' "$work/output" || fail "No scenario ran."
