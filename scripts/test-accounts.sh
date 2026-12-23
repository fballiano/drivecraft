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
    "$program" "accounts::real_${provider}::" --test-threads=1 \
      >"$logs/$provider" 2>&1 &&
      touch "$logs/$provider.ok"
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
