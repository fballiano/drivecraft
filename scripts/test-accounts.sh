#!/usr/bin/env bash
# Runs the scenarios of crates/core/tests/sync/accounts.rs with real accounts
# (CI). Each account is in the variable TEST_ACCOUNT_<PROVIDER>, from
# scripts/test-account.sh. The providers run at the same time, and the tests of
# one provider one after the other.
#
#   scripts/test-accounts.sh onedrive koofr
#   scripts/test-accounts.sh pack <file>                 # after the build
#   scripts/test-accounts.sh unpack <file> onedrive koofr  # in another job
#
# MEGA refuses requests at times, mostly when many clients use the account. When
# it refuses all tries, rclone says "unexpected end of JSON input" (go-mega issue
# #67). A test that stopped only with that error runs one more time. A wrong
# result never does: it can be a defect of DriveCraft.
#
# The packed test program has the path of the repository and of rclone in it:
# use it only in a repository folder with the same path.
set -euo pipefail
cd "$(dirname "$0")/.."

build() {
  # "Executable tests/sync/main.rs (target/debug/…/sync-1a2b)"
  local output result=0
  output=$(mktemp)
  # Not "tee /dev/stderr": Git Bash on Windows does not have it in CI.
  cargo test --locked "$@" --test sync --no-run --color never >"$output" 2>&1 || result=$?
  cat "$output" >&2
  sed -n 's/.*Executable .*(\(.*\)).*/\1/p' "$output" | tr '\\' '/' | tail -1
  rm "$output"
  return "$result"
}
# The failed tests in the output of the test program $1, one on each line. It
# fails when one of them did not stop because MEGA refused a request: the message
# of the failure must be a command of rclone or a sync, with that error in it,
# and a sync must have no other error.
# The storage use does not count, because a sync does not need it.
stopped_by_refusal() {
  tr -d '\r' <"$1" | awk '
    function finish() {
      if (name == "") return
      print name
      found++
      if (message !~ /^(rclone |the sync failed: )/ ||
          message !~ /unexpected end of JSON input/) other = 1
      name = message = ""
      inside = error = 0
    }
    /^---- .* stdout ----$/ { finish(); name = $2; next }
    /^failures:$/ { finish() }
    /^test result: FAILED/ { finish(); failed = $6 }
    name == "" { next }
    / panicked at / { message = ""; inside = 1; next }
    /^here: / { inside = 0 }
    inside && error && !/unexpected end of JSON input/ { other = 1 }
    inside { error = /^ *Error\($/ }
    inside && !/Cannot read the storage use/ { message = message $0 "\n" }
    END { exit !(found > 0 && found == failed && !other) }
  '
}
case "${1:-}" in
  pack)
    # With the options of the step "Test", so nothing compiles again.
    program=$(build --workspace)
    [ -f "$program" ]
    list=$(mktemp)
    find target/debug/build -path '*rclone-bundle*' -type f \
      \( -name rclone -o -name rclone.exe \) >"$list"
    [ -s "$list" ]
    printf '%s\n' "$program" >test-program-path
    printf '%s\n' "$program" test-program-path >>"$list"
    tar -czf "$2" -T "$list"
    rm "$list" test-program-path
    exit
    ;;
  unpack)
    tar -xzf "$2"
    program=$(cat test-program-path)
    shift 2
    ;;
  *) program=$(build -p drivecraft-core) ;;
esac
logs=$(mktemp -d)
trap 'rm -rf "$logs"' EXIT
running=()
for provider in "$@"; do
  name=TEST_ACCOUNT_$(echo "$provider" | tr '[:lower:]' '[:upper:]')
  if [ -z "${!name:-}" ]; then
    echo "::warning::No secret $name: nothing was tested with a real account."
    continue
  fi
  (
    export "DRIVECRAFT_$name=${!name}"
    log=$logs/$provider
    if "$program" "accounts::real_${provider}::" --test-threads=1 >"$log" 2>&1; then
      touch "$log.ok"
    elif [ "$provider" = mega ] && names=$(stopped_by_refusal "$log"); then
      # shellcheck disable=SC2086 # one line
      echo "::warning::MEGA refused a request. These tests run again:" $names >>"$log"
      sleep "${REPEAT_AFTER:-60}"
      # shellcheck disable=SC2086 # one argument for each name
      "$program" --exact $names --test-threads=1 >>"$log" 2>&1 && touch "$log.ok"
    fi
  ) &
  running+=("$provider")
done
wait
failed=0
for provider in ${running[@]+"${running[@]}"}; do
  echo "::group::$provider"
  cat "$logs/$provider"
  echo "::endgroup::"
  if [ ! -e "$logs/$provider.ok" ]; then
    echo "::error::A test with the real $provider account failed."
    failed=1
  fi
done
exit "$failed"
